use crate::{
    commands::wait, device::Instance, resources::Texture, vk_error, vk_types::format, VulkanDevice,
    VulkanEncoder,
};
use ash::vk;
use bee_rhi::*;
use std::{cell::Cell, rc::Rc};

pub(crate) struct Surface {
    raw: vk::SurfaceKHR,
    loader: ash::khr::surface::Instance,
}

impl Surface {
    pub fn new(instance: &Instance, window: &dyn Window) -> Result<Self> {
        let display = window
            .display_handle()
            .map_err(|error| Error::Invalid(format!("display handle: {error}")))?;
        let window = window
            .window_handle()
            .map_err(|error| Error::Invalid(format!("window handle: {error}")))?;
        let raw = unsafe {
            ash_window::create_surface(
                &instance.entry,
                &instance.raw,
                display.as_raw(),
                window.as_raw(),
                None,
            )
        }
        .map_err(|error| vk_error("create native surface", error))?;
        Ok(Self {
            raw,
            loader: ash::khr::surface::Instance::new(&instance.entry, &instance.raw),
        })
    }

    pub fn supports(&self, physical: vk::PhysicalDevice, family: u32) -> Result<bool> {
        unsafe {
            self.loader
                .get_physical_device_surface_support(physical, family, self.raw)
        }
        .map_err(|error| vk_error("vkGetPhysicalDeviceSurfaceSupportKHR", error))
    }

    fn choose_format(
        &self,
        physical: vk::PhysicalDevice,
    ) -> Result<(Format, vk::SurfaceFormatKHR)> {
        let supported = unsafe {
            self.loader
                .get_physical_device_surface_formats(physical, self.raw)
        }
        .map_err(|error| vk_error("vkGetPhysicalDeviceSurfaceFormatsKHR", error))?;
        for color in [
            Format::Bgra8Srgb,
            Format::Rgba8Srgb,
            Format::Bgra8Unorm,
            Format::Rgba8Unorm,
        ] {
            let native = vk::SurfaceFormatKHR {
                format: format(color),
                color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
            };
            if supported.contains(&native)
                || supported.as_slice()
                    == [vk::SurfaceFormatKHR {
                        format: vk::Format::UNDEFINED,
                        ..native
                    }]
            {
                return Ok((color, native));
            }
        }
        Err(Error::Unsupported(
            "surface lacks a supported sRGB presentation format".into(),
        ))
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { self.loader.destroy_surface(self.raw, None) };
    }
}

struct Control {
    requested: Cell<[u32; 2]>,
    resized: Cell<bool>,
    format: Cell<Format>,
}

pub struct VulkanSwapchain(Rc<Control>);

struct FrameSlot {
    image_available: vk::Semaphore,
    submitted: u64,
}

struct Image {
    texture: TextureId,
    render_finished: vk::Semaphore,
    presented: bool,
}

enum Rebuild {
    Ready,
    Minimized,
    Retry,
}

pub(crate) struct NativeSwapchain {
    control: Rc<Control>,
    surface: Surface,
    _window: Rc<dyn Window>,
    raw: vk::SwapchainKHR,
    extent: [u32; 2],
    slots: Vec<FrameSlot>,
    images: Vec<Image>,
    dirty: bool,
    serial: u64,
    acquired: Option<(AcquiredFrame, u32)>,
}

fn binary(device: &ash::Device) -> Result<vk::Semaphore> {
    unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
        .map_err(|error| vk_error("vkCreateSemaphore (swapchain)", error))
}

fn surface_extent(caps: vk::SurfaceCapabilitiesKHR, requested: [u32; 2]) -> vk::Extent2D {
    if requested.contains(&0) {
        return vk::Extent2D::default();
    }
    if caps.current_extent.width != u32::MAX {
        return caps.current_extent;
    }
    vk::Extent2D {
        width: requested[0].clamp(caps.min_image_extent.width, caps.max_image_extent.width),
        height: requested[1].clamp(caps.min_image_extent.height, caps.max_image_extent.height),
    }
}

impl VulkanDevice {
    pub fn create_swapchain(
        &mut self,
        window: Rc<dyn Window>,
        desc: &SwapchainDesc,
    ) -> Result<VulkanSwapchain> {
        if self.swapchain_loader.is_none() {
            return Err(Error::Unsupported(
                "create the Vulkan device with VulkanDevice::for_window".into(),
            ));
        }
        if desc.frame_slots == 0
            || desc.frame_slots as usize > self.commands.as_ref().unwrap().frame_slots()
        {
            return Err(Error::Invalid(
                "swapchain frame slots exceed available command slots".into(),
            ));
        }
        // 用户丢弃凭据后，在下一次创建交换链或设备退出时统一清理其资源。
        for index in (0..self.swapchains.len()).rev() {
            if Rc::strong_count(&self.swapchains[index].control) == 1 {
                self.drain_acquire(index)?;
                self.wait_idle()?;
                self.free_swapchain(index);
            }
        }
        let surface = Surface::new(&self.instance, window.as_ref())?;
        if !surface.supports(self.physical, self.capabilities.queues.graphics.group)? {
            return Err(Error::Unsupported(
                "graphics queue cannot present to this window".into(),
            ));
        }
        let (format, _) = surface.choose_format(self.physical)?;
        let control = Rc::new(Control {
            requested: Cell::new(desc.extent),
            resized: Cell::new(false),
            format: Cell::new(format),
        });
        let index = self.swapchains.len();
        self.swapchains.push(NativeSwapchain {
            control: control.clone(),
            surface,
            _window: window,
            raw: vk::SwapchainKHR::null(),
            extent: [0, 0],
            slots: Vec::new(),
            images: Vec::new(),
            dirty: true,
            serial: 0,
            acquired: None,
        });
        for _ in 0..desc.frame_slots {
            match binary(&self.raw) {
                Ok(image_available) => self.swapchains[index].slots.push(FrameSlot {
                    image_available,
                    submitted: 0,
                }),
                Err(error) => {
                    self.free_swapchain(index);
                    return Err(error);
                }
            }
        }
        Ok(VulkanSwapchain(control))
    }

    fn swapchain_index(&self, swapchain: &VulkanSwapchain) -> Result<usize> {
        self.swapchains
            .iter()
            .position(|state| Rc::ptr_eq(&state.control, &swapchain.0))
            .ok_or_else(|| Error::Invalid("swapchain does not belong to the device".into()))
    }

    fn graphics_queue(&self) -> &crate::commands::Queue {
        let family = self.capabilities.queues.graphics.group;
        self.commands
            .as_ref()
            .unwrap()
            .queues
            .iter()
            .find(|queue| queue.family == family)
            .unwrap()
    }

    fn rebuild_swapchain(&mut self, index: usize) -> Result<Rebuild> {
        let state = &self.swapchains[index];
        let surface = &state.surface;
        let caps = unsafe {
            surface
                .loader
                .get_physical_device_surface_capabilities(self.physical, surface.raw)
        }
        .map_err(|error| vk_error("vkGetPhysicalDeviceSurfaceCapabilitiesKHR", error))?;
        let extent = surface_extent(caps, state.control.requested.get());
        if extent.width == 0 || extent.height == 0 {
            return Ok(Rebuild::Minimized);
        }
        let (format, native) = surface.choose_format(self.physical)?;
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT;
        if !caps.supported_usage_flags.contains(usage) {
            return Err(Error::Unsupported(
                "surface images cannot be color attachments".into(),
            ));
        }
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::INHERIT,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        ]
        .into_iter()
        .find(|&flag| caps.supported_composite_alpha.contains(flag))
        .ok_or_else(|| Error::Unsupported("surface has no composite alpha mode".into()))?;
        let mut count = caps.min_image_count.saturating_add(1);
        if caps.max_image_count != 0 {
            count = count.min(caps.max_image_count);
        }
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface.raw)
            .min_image_count(count)
            .image_format(native.format)
            .image_color_space(native.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true)
            .old_swapchain(state.raw);
        if state.raw != vk::SwapchainKHR::null() {
            self.wait_idle()?;
        }
        let created = unsafe {
            self.swapchain_loader
                .as_ref()
                .unwrap()
                .create_swapchain(&info, None)
        };
        // 创建调用会使旧交换链进入退役状态，即使新建失败也要释放旧图像。
        self.free_swapchain_images(index);
        let raw = match created {
            Ok(raw) => raw,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => return Ok(Rebuild::Retry),
            Err(error) => return Err(vk_error("vkCreateSwapchainKHR", error)),
        };
        self.swapchains[index].raw = raw;
        let desc = TextureDesc {
            extent: [extent.width, extent.height],
            mips: 1,
            layers: 1,
            format,
            usage: TextureUsage::COLOR_ATTACHMENT,
            location: MemoryLocation::GpuOnly,
        };
        if let Err(error) = self.register_swapchain_images(index, desc) {
            self.free_swapchain_images(index);
            return Err(error);
        }
        let state = &mut self.swapchains[index];
        state.extent = desc.extent;
        state.control.format.set(format);
        state.control.resized.set(false);
        state.dirty = false;
        Ok(Rebuild::Ready)
    }

    fn register_swapchain_images(&mut self, index: usize, desc: TextureDesc) -> Result<()> {
        let swapchain = self.swapchains[index].raw;
        let images = unsafe {
            self.swapchain_loader
                .as_ref()
                .unwrap()
                .get_swapchain_images(swapchain)
        }
        .map_err(|error| vk_error("vkGetSwapchainImagesKHR", error))?;
        for raw in images {
            let render_finished = binary(&self.raw)?;
            let view = match self.image_view(raw, &desc, TextureAspect::COLOR) {
                Ok(view) => view,
                Err(error) => {
                    unsafe { self.raw.destroy_semaphore(render_finished, None) };
                    return Err(error);
                }
            };
            let texture = self.resources_mut().textures.insert(Texture {
                raw,
                view,
                sampled_view: None,
                desc,
                memory: None,
                indices: [BindlessIndex::INVALID; 2],
            });
            self.swapchains[index].images.push(Image {
                texture,
                render_finished,
                presented: false,
            });
        }
        Ok(())
    }

    pub(crate) fn drain_acquire(&mut self, index: usize) -> Result<()> {
        if let Some((frame, _)) = self.swapchains[index].acquired {
            // 关闭时也消费尚未提交的获取信号，才能安全销毁信号量。
            let semaphore = self.swapchains[index].slots[frame.frame_slot as usize].image_available;
            let waits = [vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
            let info = vk::SubmitInfo2::default().wait_semaphore_infos(&waits);
            unsafe {
                self.raw
                    .queue_submit2(self.graphics_queue().raw, &[info], vk::Fence::null())
            }
            .map_err(|error| vk_error("vkQueueSubmit2 (drain swapchain acquire)", error))?;
            self.swapchains[index].acquired = None;
            self.swapchains[index].dirty = true;
        }
        Ok(())
    }

    fn free_swapchain_images(&mut self, index: usize) {
        let state = &mut self.swapchains[index];
        let raw = std::mem::take(&mut state.raw);
        let images = std::mem::take(&mut state.images);
        let device = self.raw.clone();
        for image in images {
            let resources = self.resources_mut();
            let texture = resources
                .textures
                .remove(image.texture)
                .expect("live swapchain texture");
            resources.free_texture(&device, texture);
            unsafe { device.destroy_semaphore(image.render_finished, None) };
        }
        if raw != vk::SwapchainKHR::null() {
            unsafe {
                self.swapchain_loader
                    .as_ref()
                    .unwrap()
                    .destroy_swapchain(raw, None)
            };
        }
    }

    pub(crate) fn free_swapchain(&mut self, index: usize) {
        self.free_swapchain_images(index);
        let state = self.swapchains.swap_remove(index);
        for slot in &state.slots {
            unsafe { self.raw.destroy_semaphore(slot.image_available, None) };
        }
    }
}

impl VulkanSwapchain {
    pub fn try_acquire(
        &mut self,
        device: &mut VulkanDevice,
        frame_slot: u32,
    ) -> Result<AcquireResult> {
        self.acquire_with_timeout(device, frame_slot, 0)
    }

    fn acquire_with_timeout(
        &mut self,
        device: &mut VulkanDevice,
        frame_slot: u32,
        timeout: u64,
    ) -> Result<AcquireResult> {
        let index = device.swapchain_index(self)?;
        let slot = frame_slot as usize;
        let state = &device.swapchains[index];
        if state.acquired.is_some() || slot >= state.slots.len() {
            return Err(Error::Invalid(
                "swapchain frame already acquired or invalid slot".into(),
            ));
        }
        if self.0.requested.get().contains(&0) {
            return Ok(AcquireResult::Minimized);
        }
        if state.dirty || self.0.resized.get() {
            match device.rebuild_swapchain(index)? {
                Rebuild::Ready => {}
                Rebuild::Minimized => return Ok(AcquireResult::Minimized),
                Rebuild::Retry => return Ok(AcquireResult::Retry),
            }
        }
        let state = &device.swapchains[index];
        let slot = &state.slots[slot];
        if slot.submitted != 0 {
            let result = wait(
                &device.raw,
                device.graphics_queue().timeline,
                slot.submitted,
                if timeout == 0 { 0 } else { u64::MAX },
            );
            if matches!(result, Err(Error::Timeout)) {
                return Ok(AcquireResult::Retry);
            }
            result?;
        }
        let serial = state
            .serial
            .checked_add(1)
            .ok_or_else(|| Error::Backend("swapchain frame serial exhausted".into()))?;
        let acquired = unsafe {
            device
                .swapchain_loader
                .as_ref()
                .unwrap()
                .acquire_next_image(state.raw, timeout, slot.image_available, vk::Fence::null())
        };
        let state = &mut device.swapchains[index];
        let (image, suboptimal) = match acquired {
            Ok(pair) => pair,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                state.dirty = true;
                return Ok(AcquireResult::Retry);
            }
            Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Ok(AcquireResult::Retry),
            Err(error) => return Err(vk_error("vkAcquireNextImageKHR", error)),
        };
        let target = &state.images[image as usize];
        let frame = AcquiredFrame {
            texture: target.texture,
            extent: state.extent,
            frame_slot,
            serial,
            previous_layout: if target.presented {
                TextureLayout::Present
            } else {
                TextureLayout::Undefined
            },
        };
        state.serial = serial;
        state.dirty |= suboptimal;
        state.acquired = Some((frame, image));
        Ok(AcquireResult::Ready(frame))
    }
}

impl Swapchain for VulkanSwapchain {
    type Device = VulkanDevice;

    fn format(&self) -> Format {
        self.0.format.get()
    }

    fn resize(&mut self, extent: [u32; 2]) {
        if self.0.requested.replace(extent) != extent {
            self.0.resized.set(true);
        }
    }

    fn acquire(&mut self, device: &mut VulkanDevice, frame_slot: u32) -> Result<AcquireResult> {
        self.acquire_with_timeout(device, frame_slot, 100_000_000)
    }

    fn present(
        &mut self,
        encoder: VulkanEncoder<'_>,
        frame: AcquiredFrame,
        info: &SubmitInfo<'_>,
    ) -> Result<()> {
        let device = &encoder.device;
        let index = device.swapchain_index(self)?;
        let state = &device.swapchains[index];
        let (expected, image) = state
            .acquired
            .ok_or_else(|| Error::Invalid("no swapchain image acquired".into()))?;
        let slot = frame.frame_slot as usize;
        if frame != expected || encoder.queue != QueueType::Graphics || encoder.slot_index != slot {
            return Err(Error::Invalid(
                "stale swapchain frame or incompatible command slot".into(),
            ));
        }
        let target = &state.images[image as usize];
        let image_available = state.slots[slot].image_available;
        let render_finished = target.render_finished;
        let swapchain = state.raw;
        let binary_info = |semaphore| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        };
        encoder.finish(
            info,
            &[binary_info(image_available)],
            &[binary_info(render_finished)],
            |device, value| {
                let queue = device.graphics_queue().raw;
                let wait = [render_finished];
                let swapchains = [swapchain];
                let images = [image];
                let info = vk::PresentInfoKHR::default()
                    .wait_semaphores(&wait)
                    .swapchains(&swapchains)
                    .image_indices(&images);
                let state = &mut device.swapchains[index];
                state.slots[slot].submitted = value;
                state.acquired = None;
                match unsafe {
                    device
                        .swapchain_loader
                        .as_ref()
                        .unwrap()
                        .queue_present(queue, &info)
                } {
                    Ok(suboptimal) => {
                        state.images[image as usize].presented = true;
                        state.dirty |= suboptimal;
                        Ok(())
                    }
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                        state.dirty = true;
                        Ok(())
                    }
                    Err(error) => {
                        state.dirty = true;
                        Err(vk_error("vkQueuePresentKHR", error))
                    }
                }
            },
        )
    }

    fn close(self, device: &mut VulkanDevice) -> Result<()> {
        let index = device.swapchain_index(&self)?;
        device.drain_acquire(index)?;
        device.wait_idle()?;
        device.free_swapchain(index);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapchain_extent_handles_minimized_fixed_and_clamped_sizes() {
        let mut caps = vk::SurfaceCapabilitiesKHR::default()
            .current_extent(vk::Extent2D {
                width: 640,
                height: 480,
            })
            .min_image_extent(vk::Extent2D {
                width: 16,
                height: 32,
            })
            .max_image_extent(vk::Extent2D {
                width: 1024,
                height: 1024,
            });
        assert_eq!(surface_extent(caps, [0, 480]), vk::Extent2D::default());
        assert_eq!(surface_extent(caps, [800, 600]), caps.current_extent);
        caps.current_extent = vk::Extent2D {
            width: u32::MAX,
            height: u32::MAX,
        };
        assert_eq!(
            surface_extent(caps, [4, 2048]),
            vk::Extent2D {
                width: 16,
                height: 1024
            }
        );
    }
}
