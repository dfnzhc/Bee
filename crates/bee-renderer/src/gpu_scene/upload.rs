use super::*;

#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub id: BufferId,
    pub desc: BufferDesc,
}

#[derive(Clone, Copy)]
pub(super) struct Image {
    pub id: TextureId,
    pub desc: TextureDesc,
}

impl Buffer {
    pub fn new(
        device: &mut impl Device,
        size: u64,
        usage: BufferUsage,
        location: MemoryLocation,
        work: &mut SceneWork,
    ) -> Result<Self> {
        let desc = BufferDesc {
            size,
            usage,
            location,
        };
        let id = device.create_buffer(&desc)?;
        work.gpu_buffers_created += (location == MemoryLocation::GpuOnly) as u32;
        Ok(Self { id, desc })
    }

    pub fn ensure(
        slot: &mut Option<Self>,
        device: &mut impl Device,
        size: u64,
        usage: BufferUsage,
        location: MemoryLocation,
        work: &mut SceneWork,
    ) -> Result<Self> {
        if let Some(buffer) = *slot {
            if buffer.desc.size >= size {
                return Ok(buffer);
            }
        }
        let capacity = size
            .max(16)
            .checked_next_power_of_two()
            .ok_or_else(|| Error::Invalid("GPU buffer capacity overflow".into()))?;
        let buffer = Self::new(device, capacity, usage, location, work)?;
        if let Some(previous) = slot.replace(buffer) {
            device.destroy_buffer(previous.id)?;
        }
        Ok(buffer)
    }

    pub fn slice(self) -> BufferSlice {
        BufferSlice {
            buffer: self.id,
            offset: 0,
            size: self.desc.size,
        }
    }
}

pub(super) fn words(values: impl IntoIterator<Item = u32>) -> Vec<u8> {
    values.into_iter().flat_map(u32::to_le_bytes).collect()
}

pub(super) fn table(
    device: &mut impl Device,
    slot: &mut Option<Buffer>,
    data: &[u8],
    uploads: &mut Uploads,
    work: &mut SceneWork,
) -> Result<()> {
    if data.is_empty() {
        if let Some(buffer) = slot.take() {
            device.destroy_buffer(buffer.id)?;
        }
    } else {
        let buffer = Buffer::ensure(
            slot,
            device,
            data.len() as u64,
            BufferUsage::STORAGE | BufferUsage::COPY_DST,
            MemoryLocation::GpuOnly,
            work,
        )?;
        uploads.buffer(buffer, 0, data);
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Imports {
    buffers: HashMap<BufferId, RgBuffer>,
    textures: HashMap<TextureId, RgTexture>,
}

impl Imports {
    pub fn buffer(&mut self, graph: &mut GraphBuilder<'_>, buffer: Buffer) -> Result<RgBuffer> {
        if let Some(&resource) = self.buffers.get(&buffer.id) {
            return Ok(resource);
        }
        let resource =
            graph.import_buffer("scene buffer", buffer.desc, buffer.id, SCENE_BUFFER_STATE)?;
        self.buffers.insert(buffer.id, resource);
        Ok(resource)
    }

    pub fn texture(&mut self, graph: &mut GraphBuilder<'_>, image: Image) -> Result<RgTexture> {
        if let Some(&resource) = self.textures.get(&image.id) {
            return Ok(resource);
        }
        let resource =
            graph.import_texture("scene texture", image.desc, image.id, SCENE_TEXTURE_STATE)?;
        self.textures.insert(image.id, resource);
        Ok(resource)
    }
}

#[derive(Default)]
pub(super) struct Uploads {
    bytes: Vec<u8>,
    buffers: Vec<(Buffer, u64, u64, u64)>,
    textures: Vec<(Image, u64)>,
}

impl Uploads {
    fn pack(&mut self, data: &[u8]) -> u64 {
        let offset = (self.bytes.len() + 15) & !15;
        self.bytes.resize(offset, 0);
        self.bytes.extend_from_slice(data);
        offset as u64
    }

    pub fn buffer(&mut self, dst: Buffer, dst_offset: u64, data: &[u8]) {
        let source = self.pack(data);
        self.buffers
            .push((dst, dst_offset, source, data.len() as u64));
    }

    pub fn texture(&mut self, image: Image, data: &[u8]) {
        let source = self.pack(data);
        self.textures.push((image, source));
    }

    pub fn record(
        self,
        device: &mut impl Device,
        graph: &mut GraphBuilder<'_>,
        staging: &mut HashMap<u32, Buffer>,
        frame_slot: u32,
        work: &mut SceneWork,
    ) -> Result<Imports> {
        let mut imports = Imports::default();
        if self.bytes.is_empty() {
            return Ok(imports);
        }
        let mut slot = staging.get(&frame_slot).copied();
        let buffer = Buffer::ensure(
            &mut slot,
            device,
            self.bytes.len() as u64,
            BufferUsage::COPY_SRC,
            MemoryLocation::CpuToGpu,
            work,
        )?;
        staging.insert(frame_slot, buffer);
        // 只等待待复用的映射页。加速结构在 Graphics 队列上异步维护。
        device.wait_frame_slot(frame_slot)?;
        unsafe {
            device.write_buffer(
                BufferSlice {
                    size: self.bytes.len() as u64,
                    ..buffer.slice()
                },
                &self.bytes,
            )?;
        }
        work.upload_bytes = self.bytes.len() as u64;
        let staging = graph.import_buffer(
            "scene staging",
            buffer.desc,
            buffer.id,
            ResourceState::new(PipelineStage::HOST, Access::HOST_WRITE),
        )?;
        let pass = graph.add_pass("scene_upload", QueueType::Graphics, true);
        graph.read_buffer(pass, staging, BufferAccess::CopySource)?;
        let mut copies = Vec::new();
        for (dst, dst_offset, src_offset, size) in self.buffers {
            let output = if let Some(&output) = imports.buffers.get(&dst.id) {
                output
            } else {
                let current = imports.buffer(graph, dst)?;
                let output = graph.write_buffer(pass, current, BufferAccess::CopyDestination)?;
                imports.buffers.insert(dst.id, output);
                output
            };
            copies.push((output, dst_offset, src_offset, size));
        }
        let mut images = Vec::new();
        for (image, offset) in self.textures {
            let initial = graph.import_texture(
                "scene texture",
                image.desc,
                image.id,
                TextureState {
                    state: ResourceState::default(),
                    layout: TextureLayout::Undefined,
                },
            )?;
            let output = graph.write_texture(pass, initial, TextureAccess::CopyDestination)?;
            graph.export_texture(output, SCENE_TEXTURE_STATE)?;
            imports.textures.insert(image.id, output);
            images.push((output, offset, image.desc.extent));
        }
        graph.set_recording(pass, move |encoder, resources| {
            let source = resources.buffer(staging)?;
            for &(handle, dst_offset, src_offset, size) in &copies {
                let dst = resources.buffer(handle)?;
                encoder.copy_buffer(
                    BufferSlice {
                        offset: src_offset,
                        size,
                        ..source
                    },
                    BufferSlice {
                        offset: dst_offset,
                        size,
                        ..dst
                    },
                )?;
            }
            for &(handle, buffer_offset, extent) in &images {
                let (dst, _) = resources.texture(handle)?;
                encoder.copy_buffer_to_texture(
                    source.buffer,
                    dst,
                    BufferTextureCopy {
                        buffer_offset,
                        aspect: TextureAspect::COLOR,
                        mip: 0,
                        layer: 0,
                        area: Rect {
                            origin: [0, 0],
                            extent,
                        },
                    },
                )?;
            }
            Ok(())
        })?;
        Ok(imports)
    }
}
