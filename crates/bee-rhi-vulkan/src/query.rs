use crate::{retirement::Retired, vk_error, vk_types::stages, VulkanDevice, VulkanEncoder};
use ash::vk;
use bee_rhi::*;
use std::{ops::Range, time::Duration};

pub(crate) struct QueryPool {
    pub raw: vk::QueryPool,
    count: u32,
}

impl VulkanDevice {
    pub fn create_timestamp_pool(&mut self, count: u32) -> Result<Option<QueryPoolId>> {
        let queues = self.capabilities.queues;
        if [queues.graphics, queues.compute, queues.transfer]
            .iter()
            .all(|queue| queue.timestamp_bits == 0)
        {
            return Ok(None);
        }
        if count == 0 {
            return Err(Error::Invalid("timestamp pool must contain queries".into()));
        }
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::TIMESTAMP)
            .query_count(count);
        let raw = unsafe { self.raw.create_query_pool(&info, None) }
            .map_err(|error| vk_error("vkCreateQueryPool", error))?;
        Ok(Some(
            self.retirement.queries.insert(QueryPool { raw, count }),
        ))
    }

    pub fn timestamp_duration(
        &self,
        pool: QueryPoolId,
        queue: QueueType,
        start: u32,
        end: u32,
    ) -> Result<Option<Duration>> {
        let bits = self.capabilities.queues.get(queue).timestamp_bits;
        if bits == 0 {
            return Ok(None);
        }
        let pool = self.retirement.queries.get(pool)?;
        if start >= pool.count || end >= pool.count {
            return Err(Error::Invalid("timestamp query index out of range".into()));
        }
        let mut values = [0_u64; 2];
        for (index, value) in [start, end].into_iter().zip(&mut values) {
            match unsafe {
                self.raw.get_query_pool_results(
                    pool.raw,
                    index,
                    std::slice::from_mut(value),
                    vk::QueryResultFlags::TYPE_64,
                )
            } {
                Ok(()) => {}
                Err(vk::Result::NOT_READY) => return Ok(None),
                Err(error) => return Err(vk_error("vkGetQueryPoolResults", error)),
            }
        }
        let ticks = values[1].wrapping_sub(values[0]) & (u64::MAX >> (64 - bits));
        let nanos = ticks as f64 * f64::from(self.properties.limits.timestamp_period);
        Ok(Some(Duration::from_secs_f64(nanos / 1_000_000_000.0)))
    }

    pub fn destroy_query_pool(&mut self, pool: QueryPoolId) -> Result<()> {
        let pool = self.retirement.queries.remove(pool)?;
        self.retire(Retired::Query(pool));
        self.collect_garbage()
    }
}

impl VulkanEncoder<'_> {
    pub fn reset_timestamps(&mut self, pool: QueryPoolId, indices: Range<u32>) -> Result<()> {
        let pool = self.device.retirement.queries.get(pool)?;
        if self.render_area.is_some() || indices.is_empty() || indices.end > pool.count {
            return Err(Error::Invalid(
                "invalid timestamp reset range or rendering state".into(),
            ));
        }
        unsafe {
            self.device.raw.cmd_reset_query_pool(
                self.command,
                pool.raw,
                indices.start,
                indices.end - indices.start,
            )
        };
        Ok(())
    }

    pub fn write_timestamp(
        &mut self,
        pool: QueryPoolId,
        index: u32,
        stage: PipelineStage,
    ) -> Result<()> {
        let pool = self.device.retirement.queries.get(pool)?;
        let ray = self.device.capabilities.ray_tracing == RayTracingSupport::Available;
        let stage = stages(stage, ray);
        if index >= pool.count
            || stage.as_raw().count_ones() != 1
            || self
                .device
                .capabilities
                .queues
                .get(self.queue)
                .timestamp_bits
                == 0
        {
            return Err(Error::Invalid(
                "invalid timestamp stage, queue or index".into(),
            ));
        }
        unsafe {
            self.device
                .raw
                .cmd_write_timestamp2(self.command, stage, pool.raw, index)
        };
        Ok(())
    }
}
