use super::*;
use upload::Imports;

const REFITS_BEFORE_BUILD: u32 = 32;
const AS_BUILD: PipelineStage = PipelineStage::ACCELERATION_BUILD;
const AS_WRITE: ResourceState = ResourceState::new(AS_BUILD, Access::ACCELERATION_WRITE);
const AS_RW: ResourceState = ResourceState::new(
    AS_BUILD,
    Access::ACCELERATION_READ.union(Access::ACCELERATION_WRITE),
);
const AS_TRACE: ResourceState =
    ResourceState::new(PipelineStage::RAY_TRACING_SHADER, Access::ACCELERATION_READ);

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum TlasChange {
    Clean,
    Refit,
    #[default]
    Build,
}

#[derive(Default)]
pub(super) struct Acceleration {
    scratch: Option<Buffer>,
    input: Option<Buffer>,
    tlas: Option<(TlasId, u64, AccelerationSizes)>,
    change: TlasChange,
    dirty_instances: BTreeSet<usize>,
    refits: u32,
    stride: u64,
}

impl Acceleration {
    pub fn mark(&mut self, change: TlasChange) {
        self.change = self.change.max(change);
        if self.change == TlasChange::Build {
            self.dirty_instances.clear();
        }
    }

    pub fn mark_instance(&mut self, index: usize) {
        self.mark(TlasChange::Refit);
        if self.change == TlasChange::Refit {
            self.dirty_instances.insert(index);
        }
    }

    pub fn index(&self, device: &impl Device) -> Result<Option<u32>> {
        self.tlas
            .map(|(id, _, _)| device.tlas_index(id).map(|i| i.0))
            .transpose()
            .map_err(Into::into)
    }

    pub fn prepare(
        &mut self,
        device: &mut impl Device,
        meshes: &mut BTreeMap<MeshId, GpuMesh>,
        instances: &[(InstanceId, Instance)],
        draws: &[InstanceFrame],
        uploads: &mut Uploads,
        work: &mut SceneWork,
    ) -> Result<AccelerationWork> {
        if self.change == TlasChange::Clean {
            return Ok(AccelerationWork::default());
        }
        if instances.is_empty() {
            if let Some((id, _, _)) = self.tlas.take() {
                device.destroy_tlas(id)?;
            }
            self.change = TlasChange::Clean;
            return Ok(AccelerationWork::default());
        }
        let count: u32 = instances
            .len()
            .try_into()
            .map_err(|_| Error::Invalid("too many TLAS instances".into()))?;
        let sizes = match self.tlas {
            Some((_, old_count, sizes)) if old_count == u64::from(count) => sizes,
            _ => device.tlas_sizes(count, true)?,
        };
        let mut result = AccelerationWork::default();
        let mut scratch_end = 0;
        if self.change == TlasChange::Build {
            let used: BTreeSet<_> = instances.iter().map(|&(_, inst)| inst.mesh).collect();
            for key in used {
                let mesh = meshes.get_mut(&key).unwrap();
                if mesh.blas.is_some() {
                    continue;
                }
                let triangles = mesh.triangles();
                let sizes = device.blas_sizes(&BlasDesc {
                    triangles: &[triangles],
                    allow_update: false,
                })?;
                let offset = aligned(scratch_end, sizes.scratch_alignment)?;
                scratch_end = offset
                    .checked_add(sizes.build_scratch)
                    .ok_or_else(|| Error::Invalid("BLAS scratch capacity overflow".into()))?;
                let id = device.create_blas(sizes.structure)?;
                mesh.blas = Some(id);
                result.blas.push(BlasWork {
                    id,
                    vertices: mesh.vertices,
                    indices: mesh.indices,
                    triangles,
                    offset,
                    size: sizes.build_scratch,
                });
                work.blas_builds += 1;
            }
        }

        let refit = self.change == TlasChange::Refit && self.refits < REFITS_BEFORE_BUILD;
        let entry = |i: usize| {
            let instance = instances[i].1;
            AccelerationInstance {
                blas: meshes[&instance.mesh].blas.unwrap(),
                transform: affine_rows(instance.transform),
                custom_index: i as u32,
                mask: u8::MAX,
                hit_group_offset: 0,
                front_face: FrontFace::CounterClockwise,
                cull_back_faces: !draws[i].double_sided,
            }
        };
        let input = if refit {
            let input = self.input.unwrap();
            for &index in &self.dirty_instances {
                let bytes = device.encode_instances(&[entry(index)])?;
                if bytes.len() as u64 != self.stride {
                    return Err(Error::Invalid(
                        "TLAS instance encoding stride changed".into(),
                    ));
                }
                uploads.buffer(input, index as u64 * self.stride, &bytes);
            }
            self.refits += 1;
            work.tlas_updates += 1;
            input
        } else {
            let entries: Vec<_> = (0..instances.len()).map(entry).collect();
            let bytes = device.encode_instances(&entries)?;
            if bytes.is_empty() || bytes.len() % instances.len() != 0 {
                return Err(Error::Invalid("invalid TLAS instance encoding".into()));
            }
            self.stride = (bytes.len() / instances.len()) as u64;
            let input = Buffer::ensure(
                &mut self.input,
                device,
                bytes.len() as u64,
                BufferUsage::ACCELERATION_INPUT | BufferUsage::COPY_DST,
                MemoryLocation::GpuOnly,
                work,
            )?;
            uploads.buffer(input, 0, &bytes);
            self.refits = 0;
            work.tlas_builds += 1;
            input
        };
        let tlas = match self.tlas {
            Some((id, _, old_sizes)) if old_sizes.structure >= sizes.structure => id,
            previous => {
                let id = device.create_tlas(sizes.structure)?;
                if let Some((old, _, _)) = previous {
                    device.destroy_tlas(old)?;
                }
                id
            }
        };
        let tlas_scratch = if refit {
            sizes.update_scratch
        } else {
            sizes.build_scratch
        };
        let scratch = Buffer::ensure(
            &mut self.scratch,
            device,
            scratch_end.max(tlas_scratch),
            BufferUsage::ACCELERATION_SCRATCH,
            MemoryLocation::GpuOnly,
            work,
        )?;
        self.tlas = Some((tlas, u64::from(count), sizes));
        self.change = TlasChange::Clean;
        self.dirty_instances.clear();
        result.tlas = Some(TlasWork {
            tlas,
            input,
            scratch,
            scratch_size: tlas_scratch,
            count,
            refit,
        });
        Ok(result)
    }

    pub fn close(self, device: &mut impl Device) -> Result<()> {
        if let Some((id, _, _)) = self.tlas {
            device.destroy_tlas(id)?;
        }
        for buffer in [self.scratch, self.input].into_iter().flatten() {
            device.destroy_buffer(buffer.id)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct AccelerationWork {
    blas: Vec<BlasWork>,
    tlas: Option<TlasWork>,
}

struct BlasWork {
    id: BlasId,
    vertices: Buffer,
    indices: Buffer,
    triangles: BlasTriangles,
    offset: u64,
    size: u64,
}

struct TlasWork {
    tlas: TlasId,
    input: Buffer,
    scratch: Buffer,
    scratch_size: u64,
    count: u32,
    refit: bool,
}

impl AccelerationWork {
    pub fn record(
        self,
        graph: &mut GraphBuilder<'_>,
        imports: &mut Imports,
    ) -> Result<Option<PassId>> {
        let Some(tlas) = self.tlas else {
            return Ok(None);
        };
        let mut scratch = imports.buffer(graph, tlas.scratch)?;
        let blas_pass = if self.blas.is_empty() {
            None
        } else {
            let pass = graph.add_pass("blas_build", QueueType::Graphics, false);
            for build in &self.blas {
                let vertices = imports.buffer(graph, build.vertices)?;
                let indices = imports.buffer(graph, build.indices)?;
                graph.read_buffer(pass, vertices, BufferAccess::AccelerationInput)?;
                graph.read_buffer(pass, indices, BufferAccess::AccelerationInput)?;
            }
            scratch = graph.write_buffer(pass, scratch, BufferAccess::AccelerationScratch)?;
            let blas = self.blas;
            graph.set_recording(pass, move |encoder, resources| {
                let base = resources.buffer(scratch)?;
                for build in &blas {
                    encoder.build_blas(
                        build.id,
                        &BlasDesc {
                            triangles: &[build.triangles],
                            allow_update: false,
                        },
                        BufferSlice {
                            offset: build.offset,
                            size: build.size,
                            ..base
                        },
                    )?;
                }
                Ok(())
            })?;
            Some(pass)
        };
        let input = imports.buffer(graph, tlas.input)?;
        let pass = graph.add_pass(
            if tlas.refit {
                "tlas_update"
            } else {
                "tlas_build"
            },
            QueueType::Graphics,
            true,
        );
        if let Some(blas_pass) = blas_pass {
            graph.depends_on(pass, blas_pass)?;
        }
        graph.read_buffer(pass, input, BufferAccess::AccelerationInput)?;
        scratch = graph.write_buffer(pass, scratch, BufferAccess::AccelerationScratch)?;
        graph.set_recording(pass, move |encoder, resources| {
            // 加速结构本体独立于图中的输入与 scratch 缓冲。
            encoder.barriers(&BarrierBatch {
                memory: &[MemoryBarrier {
                    before: ResourceState::new(
                        AS_BUILD | PipelineStage::RAY_TRACING_SHADER,
                        Access::ACCELERATION_READ | Access::ACCELERATION_WRITE,
                    ),
                    after: AS_RW,
                }],
                ..Default::default()
            })?;
            let desc = TlasDesc {
                instances: resources.buffer(input)?,
                instance_count: tlas.count,
                allow_update: true,
            };
            let scratch = BufferSlice {
                size: tlas.scratch_size,
                ..resources.buffer(scratch)?
            };
            if tlas.refit {
                encoder.update_tlas(tlas.tlas, &desc, scratch)?;
            } else {
                encoder.build_tlas(tlas.tlas, &desc, scratch)?;
            }
            encoder.barriers(&BarrierBatch {
                memory: &[MemoryBarrier {
                    before: AS_WRITE,
                    after: AS_TRACE,
                }],
                ..Default::default()
            })?;
            Ok(())
        })?;
        Ok(Some(pass))
    }
}

fn aligned(value: u64, alignment: u64) -> Result<u64> {
    value
        .checked_add(alignment - 1)
        .map(|next| next & !(alignment - 1))
        .ok_or_else(|| Error::Invalid("scratch offset overflow".into()))
}
