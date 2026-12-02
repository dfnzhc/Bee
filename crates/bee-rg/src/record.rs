use crate::{
    graph::{Pass, Physical, ResourceDesc, Version},
    sync::Batch,
    CompiledPlan, Error, GraphBuilder, Result, RgBuffer, RgTexture,
};
use bee_rhi::*;
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};

#[derive(Clone, Copy)]
pub(crate) struct PhysicalInfo {
    pub id: Physical,
    pub desc: ResourceDesc,
    indices: [BindlessIndex; 2],
}

impl PhysicalInfo {
    pub fn new(device: &impl Device, id: Physical, desc: ResourceDesc) -> Result<Self> {
        let mut indices = [BindlessIndex::INVALID; 2];
        match (id, desc) {
            (Physical::Buffer(buffer), ResourceDesc::Buffer(desc)) => {
                if desc.usage.contains(BufferUsage::STORAGE) {
                    indices[0] = device.buffer_index(buffer)?;
                }
            }
            (Physical::Texture(texture), ResourceDesc::Texture(desc)) => {
                if desc.usage.contains(TextureUsage::SAMPLED) {
                    indices[0] = device.texture_index(texture, BindlessKind::SampledTexture)?;
                }
                if desc.usage.contains(TextureUsage::STORAGE) {
                    indices[1] = device.texture_index(texture, BindlessKind::StorageTexture)?;
                }
            }
            _ => unreachable!("physical resource has matching descriptor"),
        }
        Ok(Self { id, desc, indices })
    }
}

pub struct PassResources<'a> {
    graph: u64,
    pass: &'a Pass<'a>,
    physical: &'a [Option<PhysicalInfo>],
}

impl PassResources<'_> {
    fn get(&self, version: Version) -> Result<PhysicalInfo> {
        let access = (self.graph == version.graph)
            .then(|| self.pass.used.get(&version.slot))
            .flatten()
            .map(|&index| self.pass.accesses[index]);
        if access.is_some_and(|access| {
            (version.number == access.input && access.access.reads_previous)
                || (access.access.writes && version.number == access.input + 1)
        }) {
            return Ok(self.physical[version.slot].expect("declared live resource is materialized"));
        }
        Err(Error::Invalid(format!(
            "pass {:?} does not declare that resource version",
            self.pass.name
        )))
    }

    pub fn buffer(&self, version: RgBuffer) -> Result<BufferSlice> {
        let entry = self.get(version.0)?;
        match (entry.id, entry.desc) {
            (Physical::Buffer(buffer), ResourceDesc::Buffer(desc)) => Ok(BufferSlice {
                buffer,
                offset: 0,
                size: desc.size,
            }),
            _ => unreachable!("typed buffer handle"),
        }
    }

    pub fn texture(&self, version: RgTexture) -> Result<(TextureId, TextureDesc)> {
        let entry = self.get(version.0)?;
        match (entry.id, entry.desc) {
            (Physical::Texture(texture), ResourceDesc::Texture(desc)) => Ok((texture, desc)),
            _ => unreachable!("typed texture handle"),
        }
    }

    pub fn buffer_index(&self, version: RgBuffer) -> Result<BindlessIndex> {
        available(self.get(version.0)?.indices[0])
    }

    pub fn texture_index(&self, version: RgTexture, kind: BindlessKind) -> Result<BindlessIndex> {
        let index = match kind {
            BindlessKind::SampledTexture => 0,
            BindlessKind::StorageTexture => 1,
            _ => return Err(Error::Invalid("expected a texture bindless binding".into())),
        };
        available(self.get(version.0)?.indices[index])
    }
}

fn available(index: BindlessIndex) -> Result<BindlessIndex> {
    if index == BindlessIndex::INVALID {
        return Err(Error::Invalid(
            "resource lacks the requested bindless binding".into(),
        ));
    }
    Ok(index)
}

enum Command {
    Barriers(Batch),
    CopyBuffer(BufferSlice, BufferSlice),
    CopyToTexture(BufferId, TextureId, BufferTextureCopy),
    CopyFromTexture(TextureId, BufferId, BufferTextureCopy),
    BeginRendering(Rect, Vec<ColorAttachment>, Option<DepthStencilAttachment>),
    Scissor(Rect),
    EndRendering,
    Pipeline(PipelineId),
    Constants(u32, Range<usize>),
    Index(BufferSlice, IndexFormat),
    Draw(Range<u32>, Range<u32>),
    DrawIndexed(Range<u32>, i32, Range<u32>),
    Dispatch([u32; 3]),
    Blas(BlasId, Vec<BlasTriangles>, bool, BufferSlice, bool),
    Tlas(TlasId, TlasDesc, BufferSlice, bool),
    Trace([u32; 3]),
    ResetQueries(QueryPoolId, Range<u32>),
    Timestamp(QueryPoolId, u32, PipelineStage),
}

/// 命令流拥有所有参数，可在线程间移动并按图顺序重放。
#[derive(Default)]
pub struct PassEncoder {
    commands: Vec<Command>,
    bytes: Vec<u8>,
    render_area: Option<Rect>,
}

impl PassEncoder {
    pub(crate) fn replay(self, encoder: &mut impl CommandEncoder) -> Result<()> {
        for command in self.commands {
            match command {
                Command::Barriers(batch) => batch.record(encoder)?,
                Command::CopyBuffer(src, dst) => encoder.copy_buffer(src, dst)?,
                Command::CopyToTexture(src, dst, copy) => {
                    encoder.copy_buffer_to_texture(src, dst, copy)?
                }
                Command::CopyFromTexture(src, dst, copy) => {
                    encoder.copy_texture_to_buffer(src, dst, copy)?
                }
                Command::BeginRendering(area, colors, depth_stencil) => {
                    encoder.begin_rendering(&RenderingInfo {
                        area,
                        colors: &colors,
                        depth_stencil,
                    })?
                }
                Command::Scissor(rect) => encoder.set_scissor(rect)?,
                Command::EndRendering => encoder.end_rendering()?,
                Command::Pipeline(pipeline) => encoder.bind_pipeline(pipeline)?,
                Command::Constants(offset, bytes) => {
                    encoder.push_constants(offset, &self.bytes[bytes])?
                }
                Command::Index(buffer, format) => encoder.bind_index_buffer(buffer, format)?,
                Command::Draw(vertices, instances) => encoder.draw(vertices, instances)?,
                Command::DrawIndexed(indices, base, instances) => {
                    encoder.draw_indexed(indices, base, instances)?
                }
                Command::Dispatch(groups) => encoder.dispatch(groups)?,
                Command::Blas(id, triangles, allow_update, scratch, update) => {
                    let desc = BlasDesc {
                        triangles: &triangles,
                        allow_update,
                    };
                    if update {
                        encoder.update_blas(id, &desc, scratch)?;
                    } else {
                        encoder.build_blas(id, &desc, scratch)?;
                    }
                }
                Command::Tlas(id, desc, scratch, update) => {
                    if update {
                        encoder.update_tlas(id, &desc, scratch)?;
                    } else {
                        encoder.build_tlas(id, &desc, scratch)?;
                    }
                }
                Command::Trace(extent) => encoder.trace_rays(extent)?,
                Command::ResetQueries(pool, indices) => encoder.reset_timestamps(pool, indices)?,
                Command::Timestamp(pool, index, stage) => {
                    encoder.write_timestamp(pool, index, stage)?
                }
            }
        }
        Ok(())
    }

    fn push(&mut self, command: Command) -> bee_rhi::Result<()> {
        self.commands.push(command);
        Ok(())
    }
}

impl CommandEncoder for PassEncoder {
    fn barriers(&mut self, batch: &BarrierBatch<'_>) -> bee_rhi::Result<()> {
        self.push(Command::Barriers(Batch {
            memory: batch.memory.to_vec(),
            buffers: batch.buffers.to_vec(),
            textures: batch.textures.to_vec(),
        }))
    }
    fn copy_buffer(&mut self, src: BufferSlice, dst: BufferSlice) -> bee_rhi::Result<()> {
        self.push(Command::CopyBuffer(src, dst))
    }
    fn copy_buffer_to_texture(
        &mut self,
        src: BufferId,
        dst: TextureId,
        copy: BufferTextureCopy,
    ) -> bee_rhi::Result<()> {
        self.push(Command::CopyToTexture(src, dst, copy))
    }
    fn copy_texture_to_buffer(
        &mut self,
        src: TextureId,
        dst: BufferId,
        copy: BufferTextureCopy,
    ) -> bee_rhi::Result<()> {
        self.push(Command::CopyFromTexture(src, dst, copy))
    }
    fn begin_rendering(&mut self, info: &RenderingInfo<'_>) -> bee_rhi::Result<()> {
        self.render_area = Some(info.area);
        self.push(Command::BeginRendering(
            info.area,
            info.colors.to_vec(),
            info.depth_stencil,
        ))
    }
    fn set_scissor(&mut self, rect: Rect) -> bee_rhi::Result<()> {
        if !self.render_area.is_some_and(|area| area.contains(rect)) {
            return Err(bee_rhi::Error::Invalid(
                "scissor must be non-empty and inside the current render area".into(),
            ));
        }
        self.push(Command::Scissor(rect))
    }
    fn end_rendering(&mut self) -> bee_rhi::Result<()> {
        self.render_area = None;
        self.push(Command::EndRendering)
    }
    fn bind_pipeline(&mut self, pipeline: PipelineId) -> bee_rhi::Result<()> {
        self.push(Command::Pipeline(pipeline))
    }
    fn push_constants(&mut self, offset: u32, bytes: &[u8]) -> bee_rhi::Result<()> {
        let start = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        self.push(Command::Constants(offset, start..self.bytes.len()))
    }
    fn bind_index_buffer(
        &mut self,
        buffer: BufferSlice,
        format: IndexFormat,
    ) -> bee_rhi::Result<()> {
        self.push(Command::Index(buffer, format))
    }
    fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) -> bee_rhi::Result<()> {
        self.push(Command::Draw(vertices, instances))
    }
    fn draw_indexed(
        &mut self,
        indices: Range<u32>,
        vertex_offset: i32,
        instances: Range<u32>,
    ) -> bee_rhi::Result<()> {
        self.push(Command::DrawIndexed(indices, vertex_offset, instances))
    }
    fn dispatch(&mut self, groups: [u32; 3]) -> bee_rhi::Result<()> {
        self.push(Command::Dispatch(groups))
    }
    fn build_blas(
        &mut self,
        dst: BlasId,
        desc: &BlasDesc<'_>,
        scratch: BufferSlice,
    ) -> bee_rhi::Result<()> {
        self.push(Command::Blas(
            dst,
            desc.triangles.to_vec(),
            desc.allow_update,
            scratch,
            false,
        ))
    }
    fn update_blas(
        &mut self,
        dst: BlasId,
        desc: &BlasDesc<'_>,
        scratch: BufferSlice,
    ) -> bee_rhi::Result<()> {
        self.push(Command::Blas(
            dst,
            desc.triangles.to_vec(),
            desc.allow_update,
            scratch,
            true,
        ))
    }
    fn build_tlas(
        &mut self,
        dst: TlasId,
        desc: &TlasDesc,
        scratch: BufferSlice,
    ) -> bee_rhi::Result<()> {
        self.push(Command::Tlas(dst, *desc, scratch, false))
    }
    fn update_tlas(
        &mut self,
        dst: TlasId,
        desc: &TlasDesc,
        scratch: BufferSlice,
    ) -> bee_rhi::Result<()> {
        self.push(Command::Tlas(dst, *desc, scratch, true))
    }
    fn trace_rays(&mut self, extent: [u32; 3]) -> bee_rhi::Result<()> {
        self.push(Command::Trace(extent))
    }
    fn reset_timestamps(&mut self, pool: QueryPoolId, indices: Range<u32>) -> bee_rhi::Result<()> {
        self.push(Command::ResetQueries(pool, indices))
    }
    fn write_timestamp(
        &mut self,
        pool: QueryPoolId,
        index: u32,
        stage: PipelineStage,
    ) -> bee_rhi::Result<()> {
        self.push(Command::Timestamp(pool, index, stage))
    }
    fn submit(self, _: &SubmitInfo<'_>) -> bee_rhi::Result<()> {
        Err(bee_rhi::Error::Invalid("the graph owns submission".into()))
    }
}

fn record_pass(
    graph: &GraphBuilder<'_>,
    index: usize,
    physical: &[Option<PhysicalInfo>],
) -> Result<PassEncoder> {
    let mut encoder = PassEncoder::default();
    let pass = &graph.passes[index];
    if let Some(record) = &pass.record {
        record(
            &mut encoder,
            &PassResources {
                graph: graph.id,
                pass,
                physical,
            },
        )?;
    }
    Ok(encoder)
}

struct Parallel<'a> {
    graph: &'a GraphBuilder<'a>,
    plan: &'a CompiledPlan,
    physical: &'a [Option<PhysicalInfo>],
    remaining: Vec<AtomicUsize>,
    streams: Vec<OnceLock<Result<PassEncoder>>>,
}

impl Parallel<'_> {
    fn schedule<'scope>(&'scope self, scope: &rayon::Scope<'scope>, index: usize) {
        scope.spawn(move |scope| {
            let recorded = if self.plan.incoming[index]
                .iter()
                .any(|&p| self.streams[p].get().is_some_and(Result::is_err))
            {
                Err(Error::Invalid("predecessor recording failed".into()))
            } else {
                record_pass(self.graph, index, self.physical)
            };
            assert!(self.streams[index].set(recorded).is_ok());
            for &successor in &self.plan.outgoing[index] {
                if self.remaining[successor].fetch_sub(1, Ordering::AcqRel) == 1 {
                    self.schedule(scope, successor);
                }
            }
        });
    }
}

pub(crate) fn record(
    graph: &GraphBuilder<'_>,
    plan: &CompiledPlan,
    physical: &[Option<PhysicalInfo>],
    workers: Option<&rayon::ThreadPool>,
) -> Result<Vec<Option<PassEncoder>>> {
    let mut streams = (0..graph.passes.len()).map(|_| None).collect::<Vec<_>>();
    if let Some(workers) = workers {
        let task = Parallel {
            graph,
            plan,
            physical,
            remaining: plan
                .incoming
                .iter()
                .map(|edges| AtomicUsize::new(edges.len()))
                .collect(),
            streams: streams.iter().map(|_| OnceLock::new()).collect(),
        };
        workers.scope(|scope| {
            for &index in &plan.order {
                if plan.incoming[index].is_empty() {
                    task.schedule(scope, index);
                }
            }
        });
        let mut recorded = task
            .streams
            .into_iter()
            .map(OnceLock::into_inner)
            .collect::<Vec<_>>();
        for &index in &plan.order {
            streams[index] = Some(recorded[index].take().expect("live pass was recorded")?);
        }
    } else {
        for &index in &plan.order {
            streams[index] = Some(record_pass(graph, index, physical)?);
        }
    }
    Ok(streams)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mock::{Event, MockDevice},
        GraphCompiler,
    };
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };

    #[test]
    fn scissors_replay_in_draw_order_and_stay_within_the_render_area() {
        let mut pass = PassEncoder::default();
        let area = Rect {
            origin: [4, 5],
            extent: [3, 3],
        };
        let scissors = [
            Rect {
                origin: [4, 5],
                extent: [1, 1],
            },
            Rect {
                origin: [5, 6],
                extent: [2, 2],
            },
        ];
        assert!(pass.set_scissor(area).is_err());
        pass.begin_rendering(&RenderingInfo {
            area,
            colors: &[],
            depth_stencil: None,
        })
        .unwrap();
        for invalid in [
            Rect { origin: [3, 5], ..area },
            Rect { extent: [0, 1], ..area },
            Rect { extent: [u32::MAX, 1], ..area },
        ] {
            assert!(pass.set_scissor(invalid).is_err());
        }
        for (index, rect) in scissors.into_iter().enumerate() {
            pass.push_constants(0, &[index as u8]).unwrap();
            pass.set_scissor(rect).unwrap();
            pass.draw_indexed(0..3, index as i32, 0..1).unwrap();
        }
        pass.end_rendering().unwrap();
        assert!(pass.set_scissor(area).is_err());

        let mut device = MockDevice::new(false);
        let mut encoder = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        pass.replay(&mut encoder).unwrap();
        encoder.submit(&SubmitInfo::default()).unwrap();
        assert!(matches!(
            device.events.as_slice(),
            [
                Event::Begin(_, _),
                Event::Constants(0, first),
                Event::Scissor(a),
                Event::DrawIndexed(_, 0, _),
                Event::Constants(0, second),
                Event::Scissor(b),
                Event::DrawIndexed(_, 1, _),
                Event::Submit { .. }
            ] if first == &[0] && second == &[1] && [*a, *b] == scissors
        ));
    }

    #[test]
    fn independent_passes_record_concurrently_and_replay_in_topological_order() {
        fn send<T: Send>() {}
        fn sync<T: Sync>() {}
        send::<PassEncoder>();
        sync::<PassResources<'_>>();
        assert!(PassEncoder::default()
            .submit(&SubmitInfo::default())
            .is_err());

        let parallel = AtomicBool::new(true);
        let started = AtomicUsize::new(0);
        let finished = AtomicUsize::new(0);
        let mut graph = GraphBuilder::new();
        let first = graph.add_pass("first", QueueType::Compute, false);
        let second = graph.add_pass("second", QueueType::Compute, false);
        let last = graph.add_pass("join", QueueType::Compute, true);
        for (pass, byte) in [(first, 1), (second, 2)] {
            let (parallel, started, finished) = (&parallel, &started, &finished);
            graph
                .set_recording(pass, move |encoder, _| {
                    if parallel.load(Ordering::Relaxed) {
                        started.fetch_add(1, Ordering::SeqCst);
                        let expiry = Instant::now() + Duration::from_secs(2);
                        while started.load(Ordering::SeqCst) != 2 {
                            assert!(
                                Instant::now() < expiry,
                                "independent passes did not overlap"
                            );
                            std::thread::yield_now();
                        }
                    }
                    encoder.push_constants(0, &[byte])?;
                    finished.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .unwrap();
            graph.depends_on(last, pass).unwrap();
        }
        graph
            .set_recording(last, |encoder, _| {
                assert_eq!(finished.load(Ordering::SeqCst), 2);
                encoder.push_constants(0, &[3])?;
                Ok(())
            })
            .unwrap();
        let mut compiler = GraphCompiler::default();
        let plan = compiler.compile(&graph).unwrap();
        let workers = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let replay = |pool| {
            let mut device = MockDevice::new(false);
            let mut streams = record(&graph, plan, &[], pool).unwrap();
            let mut encoder = unsafe { device.begin_commands(QueueType::Compute, 0) }.unwrap();
            for &index in &plan.order {
                streams[index].take().unwrap().replay(&mut encoder).unwrap();
            }
            encoder.submit(&SubmitInfo::default()).unwrap();
            device
                .events
                .into_iter()
                .filter_map(|event| match event {
                    Event::Constants(offset, bytes) => Some((offset, bytes)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let par = replay(Some(&workers));
        parallel.store(false, Ordering::Relaxed);
        finished.store(0, Ordering::Relaxed);
        assert_eq!(par, replay(None));
        assert_eq!(par, [(0, vec![1]), (0, vec![2]), (0, vec![3])]);
    }
}
