use crate::{
    arena::Arena,
    bindless::Sampler,
    commands::{create_timeline, wait},
    pipeline::Pipeline,
    query::QueryPool,
    ray::Acceleration,
    resources::{Buffer, Texture},
    vk_error, VulkanDevice,
};
use ash::vk;
use bee_rhi::*;
use std::{collections::VecDeque, time::Duration};

pub(crate) struct Timeline {
    pub raw: vk::Semaphore,
    pub signal: u64,
    pub signal_queue: Option<u32>,
}

pub(crate) enum Retired {
    Buffer(Buffer),
    Texture(Texture),
    Sampler(Sampler),
    Timeline(Timeline),
    Pipeline(Pipeline),
    Query(QueryPool),
    Acceleration(Acceleration),
}

#[derive(Default)]
pub(crate) struct Retirement {
    pending: VecDeque<([u64; 3], Retired)>,
    pub timelines: Arena<TimelineId, Timeline>,
    pub pipelines: Arena<PipelineId, Pipeline>,
    pub queries: Arena<QueryPoolId, QueryPool>,
    pub blases: Arena<BlasId, Acceleration>,
    pub tlases: Arena<TlasId, Acceleration>,
}

impl VulkanDevice {
    pub(crate) fn retire(&mut self, object: Retired) {
        let queues = &self.commands.as_ref().unwrap().queues;
        let mut points = [0; 3];
        for (point, queue) in points.iter_mut().zip(queues) {
            *point = queue.value;
        }
        self.retirement.pending.push_back((points, object));
    }

    fn release(&mut self, object: Retired) {
        let raw = self.raw.clone();
        match object {
            Retired::Buffer(buffer) => {
                let index = buffer.index;
                self.resources_mut().free_buffer(&raw, buffer);
                self.bindless_mut().release(BindlessKind::Buffer, index);
            }
            Retired::Texture(texture) => {
                let [sampled, storage] = texture.indices;
                self.resources_mut().free_texture(&raw, texture);
                self.bindless_mut()
                    .release(BindlessKind::SampledTexture, sampled);
                self.bindless_mut()
                    .release(BindlessKind::StorageTexture, storage);
            }
            Retired::Sampler(sampler) => {
                unsafe { raw.destroy_sampler(sampler.raw, None) };
                self.bindless_mut()
                    .release(BindlessKind::Sampler, sampler.index);
            }
            Retired::Timeline(timeline) => unsafe { raw.destroy_semaphore(timeline.raw, None) },
            Retired::Pipeline(pipeline) => self.free_pipeline(pipeline),
            Retired::Query(pool) => unsafe { raw.destroy_query_pool(pool.raw, None) },
            Retired::Acceleration(object) => self.free_acceleration(object),
        }
    }

    pub fn collect_garbage(&mut self) -> Result<()> {
        if self.retirement.pending.is_empty() {
            return Ok(());
        }
        let mut completed = [0; 3];
        for (value, queue) in completed
            .iter_mut()
            .zip(&self.commands.as_ref().unwrap().queues)
        {
            *value = unsafe { self.raw.get_semaphore_counter_value(queue.timeline) }
                .map_err(|error| vk_error("vkGetSemaphoreCounterValue", error))?;
        }
        while self.retirement.pending.front().is_some_and(|(points, _)| {
            points
                .iter()
                .zip(completed)
                .all(|(&point, value)| point <= value)
        }) {
            let (_, object) = self.retirement.pending.pop_front().unwrap();
            self.release(object);
        }
        Ok(())
    }

    pub(crate) fn release_after_idle(&mut self) {
        while let Some((_, object)) = self.retirement.pending.pop_front() {
            self.release(object);
        }
    }

    pub fn destroy_buffer(&mut self, buffer: BufferId) -> Result<()> {
        let buffer = self.resources_mut().buffers.remove(buffer)?;
        self.retire(Retired::Buffer(buffer));
        self.collect_garbage()
    }

    pub fn destroy_texture(&mut self, texture: TextureId) -> Result<()> {
        if self.resources().textures.get(texture)?.memory.is_none() {
            return Err(Error::Invalid("swapchain owns the texture".into()));
        }
        let texture = self.resources_mut().textures.remove(texture)?;
        self.retire(Retired::Texture(texture));
        self.collect_garbage()
    }

    pub fn create_timeline(&mut self, initial_value: u64) -> Result<TimelineId> {
        let raw = create_timeline(&self.raw, initial_value)?;
        Ok(self.retirement.timelines.insert(Timeline {
            raw,
            signal: initial_value,
            signal_queue: None,
        }))
    }

    pub fn timeline_value(&self, timeline: TimelineId) -> Result<u64> {
        let raw = self.retirement.timelines.get(timeline)?.raw;
        unsafe { self.raw.get_semaphore_counter_value(raw) }
            .map_err(|error| vk_error("vkGetSemaphoreCounterValue", error))
    }

    pub fn wait_timeline(&self, timeline: TimelineId, value: u64, timeout: Duration) -> Result<()> {
        let raw = self.retirement.timelines.get(timeline)?.raw;
        wait(
            &self.raw,
            raw,
            value,
            timeout.as_nanos().min(u64::MAX as u128) as u64,
        )
    }

    pub fn destroy_timeline(&mut self, timeline: TimelineId) -> Result<()> {
        let timeline = self.retirement.timelines.remove(timeline)?;
        self.retire(Retired::Timeline(timeline));
        self.collect_garbage()
    }
}
