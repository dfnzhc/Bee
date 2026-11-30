use crate::bindless::Bindless;
use crate::commands::CommandSlots;
use crate::diagnostics::{callback, DiagnosticLog, ValidationStatus};
use crate::resources::Resources;
use crate::retirement::Retirement;
use crate::swapchain::{NativeSwapchain, Surface};
use crate::vk_error;
use ash::{vk, Entry};
use bee_rhi::{
    BindlessLimits, DeviceCapabilities, Error, QueueInfo, QueueTopology, RayTracingSupport, Result,
    Window,
};
use std::sync::Arc;
use std::{
    cell::Cell,
    ffi::{c_char, CStr},
};

#[derive(Clone, Copy, Debug)]
pub struct DeviceOptions {
    pub validation: bool,
    pub ray_tracing: bool,
    pub frame_slots: u32,
}

impl Default for DeviceOptions {
    fn default() -> Self {
        Self {
            validation: cfg!(debug_assertions),
            ray_tracing: true,
            frame_slots: 2,
        }
    }
}

pub(crate) struct Instance {
    pub entry: Entry,
    pub raw: ash::Instance,
    pub validation: ValidationStatus,
    pub log: Arc<DiagnosticLog>,
    messenger: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
}

impl Instance {
    fn new(validation: bool, required_extensions: &[*const c_char]) -> Result<Self> {
        let entry = unsafe { Entry::load() }
            .map_err(|error| Error::Backend(format!("load Vulkan: {error}")))?;
        let api = unsafe { entry.try_enumerate_instance_version() }
            .map_err(|error| vk_error("vkEnumerateInstanceVersion", error))?
            .unwrap_or(vk::API_VERSION_1_0);
        check_version(api).map_err(Error::Unsupported)?;

        let layers = unsafe { entry.enumerate_instance_layer_properties() }
            .map_err(|error| vk_error("vkEnumerateInstanceLayerProperties", error))?;
        let extensions = unsafe { entry.enumerate_instance_extension_properties(None) }
            .map_err(|error| vk_error("vkEnumerateInstanceExtensionProperties", error))?;
        let validation_layer = c"VK_LAYER_KHRONOS_validation";
        let enabled = validation
            && layers.iter().any(|layer| {
                (unsafe { CStr::from_ptr(layer.layer_name.as_ptr()) }) == validation_layer
            });
        let debug = enabled && has_extension(&extensions, ash::ext::debug_utils::NAME);
        let status = match (validation, enabled, debug) {
            (false, _, _) => ValidationStatus::Disabled,
            (true, false, _) => ValidationStatus::Unavailable,
            (true, true, false) => ValidationStatus::EnabledWithoutCallback,
            (true, true, true) => ValidationStatus::Enabled,
        };
        let mut extension_names = required_extensions.to_vec();
        if debug {
            extension_names.push(ash::ext::debug_utils::NAME.as_ptr());
        }
        let layer_names = [validation_layer.as_ptr()];
        let log = Arc::<DiagnosticLog>::default();
        let mut debug_info = vk::DebugUtilsMessengerCreateInfoEXT::default()
            .message_severity(
                vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                    | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
            )
            .message_type(
                vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                    | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                    | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
            )
            .pfn_user_callback(Some(callback))
            .user_data(Arc::as_ptr(&log).cast_mut().cast());
        let app = vk::ApplicationInfo::default()
            .application_name(c"Bee RHI")
            .api_version(vk::API_VERSION_1_3);
        let mut info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_extension_names(&extension_names);
        if enabled {
            info = info.enabled_layer_names(&layer_names);
        }
        if debug {
            info = info.push_next(&mut debug_info);
        }
        let raw = unsafe { entry.create_instance(&info, None) }
            .map_err(|error| vk_error("vkCreateInstance", error))?;
        let mut instance = Self {
            entry,
            raw,
            validation: status,
            log,
            messenger: None,
        };
        if debug {
            let loader = ash::ext::debug_utils::Instance::new(&instance.entry, &instance.raw);
            let messenger = unsafe { loader.create_debug_utils_messenger(&debug_info, None) }
                .map_err(|error| vk_error("vkCreateDebugUtilsMessengerEXT", error))?;
            instance.messenger = Some((loader, messenger));
        }
        Ok(instance)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            if let Some((loader, messenger)) = &self.messenger {
                loader.destroy_debug_utils_messenger(*messenger, None);
            }
            self.raw.destroy_instance(None);
        }
    }
}

const RAY_EXTENSIONS: [&CStr; 3] = [
    ash::khr::acceleration_structure::NAME,
    ash::khr::ray_tracing_pipeline::NAME,
    ash::khr::deferred_host_operations::NAME,
];

struct Candidate {
    physical: vk::PhysicalDevice,
    properties: vk::PhysicalDeviceProperties,
    memory: vk::PhysicalDeviceMemoryProperties,
    uuid: [u8; vk::UUID_SIZE],
    capabilities: DeviceCapabilities,
    update_unused: bool,
}

impl Candidate {
    fn score(&self) -> (u32, u64, [u8; vk::UUID_SIZE]) {
        let base = match self.properties.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => 1000,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 200,
            _ => 0,
        };
        let ray = match self.capabilities.ray_tracing {
            RayTracingSupport::Available => 500,
            RayTracingSupport::Unavailable(_) => 0,
        };
        let queues = self.capabilities.queues;
        let compute = if queues.compute.group != queues.graphics.group {
            20
        } else {
            0
        };
        let transfer = if queues.transfer.group != queues.graphics.group
            && queues.transfer.group != queues.compute.group
        {
            10
        } else {
            0
        };
        (
            base + ray + compute + transfer,
            self.capabilities.device_local_bytes,
            self.uuid,
        )
    }
}

fn check_version(version: u32) -> std::result::Result<(), String> {
    if vk::api_version_variant(version) != 0 || version < vk::API_VERSION_1_3 {
        return Err(format!(
            "Vulkan 1.3 required, found {}.{}.{}",
            vk::api_version_major(version),
            vk::api_version_minor(version),
            vk::api_version_patch(version)
        ));
    }
    Ok(())
}

fn has_extension(extensions: &[vk::ExtensionProperties], name: &CStr) -> bool {
    extensions
        .iter()
        .any(|extension| (unsafe { CStr::from_ptr(extension.extension_name.as_ptr()) }) == name)
}

fn queue_topology(
    queues: &[vk::QueueFamilyProperties],
    present: impl Fn(u32) -> bool,
) -> Option<QueueTopology> {
    let find = |required, excluded, for_present: bool| {
        queues.iter().enumerate().find_map(|(index, queue)| {
            (queue.queue_count > 0
                && queue.queue_flags.contains(required)
                && !queue.queue_flags.intersects(excluded)
                && (!for_present || present(index as u32)))
            .then_some(QueueInfo {
                group: index as u32,
                timestamp_bits: queue.timestamp_valid_bits,
            })
        })
    };
    let graphics_flag = vk::QueueFlags::GRAPHICS;
    let compute_flag = vk::QueueFlags::COMPUTE;
    let none = vk::QueueFlags::empty();
    let graphics = find(graphics_flag | compute_flag, none, true)
        .or_else(|| find(graphics_flag, none, true))?;
    let compute =
        find(compute_flag, graphics_flag, false).or_else(|| find(compute_flag, none, false))?;
    let transfer = find(
        vk::QueueFlags::TRANSFER,
        graphics_flag | compute_flag,
        false,
    )
    .unwrap_or(compute);
    Some(QueueTopology {
        graphics,
        compute,
        transfer,
    })
}

fn bindless_limits(
    limits: &vk::PhysicalDeviceVulkan12Properties<'_>,
    rays: Option<&vk::PhysicalDeviceAccelerationStructurePropertiesKHR<'_>>,
) -> BindlessLimits {
    let target = BindlessLimits::MAX;
    let mut sizes = [
        target
            .buffers
            .min(limits.max_descriptor_set_update_after_bind_storage_buffers)
            .min(limits.max_per_stage_descriptor_update_after_bind_storage_buffers),
        target
            .sampled_textures
            .min(limits.max_descriptor_set_update_after_bind_sampled_images)
            .min(limits.max_per_stage_descriptor_update_after_bind_sampled_images),
        target
            .storage_textures
            .min(limits.max_descriptor_set_update_after_bind_storage_images)
            .min(limits.max_per_stage_descriptor_update_after_bind_storage_images),
        target
            .samplers
            .min(limits.max_descriptor_set_update_after_bind_samplers)
            .min(limits.max_per_stage_descriptor_update_after_bind_samplers),
        rays.map_or(0, |ray| {
            target
                .acceleration_structures
                .min(ray.max_descriptor_set_update_after_bind_acceleration_structures)
                .min(ray.max_per_stage_descriptor_update_after_bind_acceleration_structures)
        }),
    ];
    // 保留每类资源至少一个槽位，再按硬件总限额等比例缩小。
    let budget = limits
        .max_update_after_bind_descriptors_in_all_pools
        .min(limits.max_per_stage_update_after_bind_resources);
    let slots = sizes.iter().filter(|&&size| size != 0).count() as u32;
    let total: u32 = sizes.iter().sum();
    if total > budget {
        for size in &mut sizes {
            if *size > 0 {
                *size = if budget >= slots {
                    1 + (u64::from(*size - 1) * u64::from(budget - slots)
                        / u64::from(total - slots)) as u32
                } else {
                    0
                };
            }
        }
    }
    BindlessLimits {
        buffers: sizes[0],
        sampled_textures: sizes[1],
        storage_textures: sizes[2],
        samplers: sizes[3],
        acceleration_structures: sizes[4],
    }
}

fn inspect(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    properties: vk::PhysicalDeviceProperties,
    name: String,
    allow_ray_tracing: bool,
    surface: Option<&Surface>,
) -> std::result::Result<Candidate, String> {
    check_version(properties.api_version)?;
    let queues = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }
        .map_err(|error| format!("enumerate device extensions: {error:?}"))?;
    let present = if let Some(surface) = surface {
        if !has_extension(&extensions, ash::khr::swapchain::NAME) {
            return Err("VK_KHR_swapchain unavailable".into());
        }
        (0..queues.len() as u32)
            .map(|family| surface.supports(physical, family))
            .collect::<Result<Vec<_>>>()
            .map_err(|error| error.to_string())?
    } else {
        vec![true; queues.len()]
    };
    let queues = queue_topology(&queues, |family| present[family as usize])
        .ok_or("graphics with presentation support and compute queues required")?;
    let mut ray_missing = Vec::new();
    if allow_ray_tracing {
        for extension in RAY_EXTENSIONS {
            if !has_extension(&extensions, extension) {
                ray_missing.push(extension.to_string_lossy().into_owned());
            }
        }
    } else {
        ray_missing.push("ray tracing disabled by device options".into());
    }
    let ray_extensions = ray_missing.is_empty();
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
    let mut acc = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default();
    let mut ray = vk::PhysicalDeviceRayTracingPipelineFeaturesKHR::default();
    let mut features = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut f12)
        .push_next(&mut f13);
    if ray_extensions {
        features = features.push_next(&mut acc).push_next(&mut ray);
    }
    unsafe { instance.get_physical_device_features2(physical, &mut features) };
    let missing = [
        (f13.dynamic_rendering, "dynamicRendering"),
        (f13.synchronization2, "synchronization2"),
        (f12.timeline_semaphore, "timelineSemaphore"),
        (f12.buffer_device_address, "bufferDeviceAddress"),
        (f12.descriptor_indexing, "descriptorIndexing"),
        (f12.runtime_descriptor_array, "runtimeDescriptorArray"),
        (
            f12.descriptor_binding_partially_bound,
            "descriptorBindingPartiallyBound",
        ),
        (
            f12.descriptor_binding_storage_buffer_update_after_bind,
            "descriptorBindingStorageBufferUpdateAfterBind",
        ),
        (
            f12.descriptor_binding_sampled_image_update_after_bind,
            "descriptorBindingSampledImageUpdateAfterBind",
        ),
        (
            f12.descriptor_binding_storage_image_update_after_bind,
            "descriptorBindingStorageImageUpdateAfterBind",
        ),
        (
            f12.shader_storage_buffer_array_non_uniform_indexing,
            "shaderStorageBufferArrayNonUniformIndexing",
        ),
        (
            f12.shader_sampled_image_array_non_uniform_indexing,
            "shaderSampledImageArrayNonUniformIndexing",
        ),
        (
            f12.shader_storage_image_array_non_uniform_indexing,
            "shaderStorageImageArrayNonUniformIndexing",
        ),
    ]
    .into_iter()
    .filter_map(|(supported, name)| (supported == vk::FALSE).then_some(name))
    .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!("missing features {}", missing.join(", ")));
    }
    if ray_extensions {
        for (supported, name) in [
            (acc.acceleration_structure, "accelerationStructure"),
            (
                acc.descriptor_binding_acceleration_structure_update_after_bind,
                "descriptorBindingAccelerationStructureUpdateAfterBind",
            ),
            (ray.ray_tracing_pipeline, "rayTracingPipeline"),
        ] {
            if supported == vk::FALSE {
                ray_missing.push(name.into());
            }
        }
    }

    let mut id = vk::PhysicalDeviceIDProperties::default();
    let mut p12 = vk::PhysicalDeviceVulkan12Properties::default();
    let mut acc_limits = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
    let mut props = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut id)
        .push_next(&mut p12);
    if ray_extensions {
        props = props.push_next(&mut acc_limits);
    }
    unsafe { instance.get_physical_device_properties2(physical, &mut props) };
    let mut bindless = bindless_limits(&p12, ray_missing.is_empty().then_some(&acc_limits));
    if ray_missing.is_empty() && bindless.acceleration_structures == 0 {
        ray_missing.push("update-after-bind acceleration structure limits".into());
        bindless = bindless_limits(&p12, None);
    }
    if [
        bindless.buffers,
        bindless.sampled_textures,
        bindless.storage_textures,
        bindless.samplers,
    ]
    .contains(&0)
    {
        return Err("insufficient update-after-bind bindless descriptor limits".into());
    }
    let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
    let local = memory.memory_heaps[..memory.memory_heap_count as usize]
        .iter()
        .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
        .map(|heap| heap.size)
        .sum();
    let version = properties.api_version;
    Ok(Candidate {
        physical,
        properties,
        memory,
        uuid: id.device_uuid,
        update_unused: f12.descriptor_binding_update_unused_while_pending != vk::FALSE,
        capabilities: DeviceCapabilities {
            adapter_name: name,
            api_version: [
                vk::api_version_major(version),
                vk::api_version_minor(version),
                vk::api_version_patch(version),
            ],
            device_local_bytes: local,
            queues,
            bindless,
            ray_tracing: if ray_missing.is_empty() {
                RayTracingSupport::Available
            } else {
                RayTracingSupport::Unavailable(ray_missing)
            },
        },
    })
}

pub struct VulkanDevice {
    pub(crate) raw: ash::Device,
    pub(crate) instance: Instance,
    pub(crate) physical: vk::PhysicalDevice,
    pub(crate) properties: vk::PhysicalDeviceProperties,
    pub(crate) memory: vk::PhysicalDeviceMemoryProperties,
    pub(crate) capabilities: DeviceCapabilities,
    resources: Option<Resources>,
    pub(crate) commands: Option<CommandSlots>,
    pub(crate) bindless: Option<Bindless>,
    pub(crate) ray: Option<crate::ray::RayTracing>,
    pub(crate) swapchain_loader: Option<ash::khr::swapchain::Device>,
    pub(crate) swapchains: Vec<NativeSwapchain>,
    pub(crate) retirement: Retirement,
    pub(crate) counts: Cell<ObjectCounts>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ObjectCounts {
    pub image_views: u64,
    pub framebuffers: u64,
    pub samplers: u64,
    pub descriptor_pools: u64,
    pub fences: u64,
}

impl VulkanDevice {
    pub fn new(options: DeviceOptions) -> Result<Self> {
        Self::initialize(options, None)
    }

    pub fn for_window(options: DeviceOptions, window: &dyn Window) -> Result<Self> {
        Self::initialize(options, Some(window))
    }

    fn initialize(options: DeviceOptions, window: Option<&dyn Window>) -> Result<Self> {
        if options.frame_slots == 0 {
            return Err(Error::Invalid(
                "at least one command frame slot is required".into(),
            ));
        }
        let extensions = match window {
            Some(window) => {
                let display = window
                    .display_handle()
                    .map_err(|error| Error::Invalid(format!("display handle: {error}")))?;
                ash_window::enumerate_required_extensions(display.as_raw())
                    .map_err(|error| vk_error("window surface extensions", error))?
            }
            None => &[],
        };
        let instance = Instance::new(options.validation, extensions)?;
        let surface = window
            .map(|window| Surface::new(&instance, window))
            .transpose()?;
        let physical_devices = unsafe { instance.raw.enumerate_physical_devices() }
            .map_err(|error| vk_error("vkEnumeratePhysicalDevices", error))?;
        let mut candidates = Vec::new();
        let mut rejected = Vec::new();
        for physical in physical_devices {
            let properties = unsafe { instance.raw.get_physical_device_properties(physical) };
            let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            match inspect(
                &instance.raw,
                physical,
                properties,
                name.clone(),
                options.ray_tracing,
                surface.as_ref(),
            ) {
                Ok(candidate) => candidates.push(candidate),
                Err(reason) => rejected.push(format!("{name}: {reason}")),
            }
        }
        let selected = candidates
            .into_iter()
            .max_by_key(Candidate::score)
            .ok_or_else(|| {
                let reasons = if rejected.is_empty() {
                    "no physical devices reported".into()
                } else {
                    rejected.join("; ")
                };
                Error::Unsupported(format!("no suitable Vulkan 1.3 device: {reasons}"))
            })?;
        let topology = selected.capabilities.queues;
        let mut families = [
            topology.graphics.group,
            topology.compute.group,
            topology.transfer.group,
        ]
        .to_vec();
        families.sort_unstable();
        families.dedup();
        let queue_infos = families
            .iter()
            .map(|&index| {
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(index)
                    .queue_priorities(&[1.0])
            })
            .collect::<Vec<_>>();

        let mut f12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .buffer_device_address(true)
            .descriptor_indexing(true)
            .runtime_descriptor_array(true)
            .descriptor_binding_partially_bound(true)
            .descriptor_binding_storage_buffer_update_after_bind(true)
            .descriptor_binding_sampled_image_update_after_bind(true)
            .descriptor_binding_storage_image_update_after_bind(true)
            .shader_storage_buffer_array_non_uniform_indexing(true)
            .shader_sampled_image_array_non_uniform_indexing(true)
            .shader_storage_image_array_non_uniform_indexing(true)
            .descriptor_binding_update_unused_while_pending(selected.update_unused);
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let mut accel = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default()
            .acceleration_structure(true)
            .descriptor_binding_acceleration_structure_update_after_bind(true);
        let mut ray =
            vk::PhysicalDeviceRayTracingPipelineFeaturesKHR::default().ray_tracing_pipeline(true);
        let mut extension_names = Vec::new();
        if window.is_some() {
            extension_names.push(ash::khr::swapchain::NAME.as_ptr());
        }
        let mut info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_infos)
            .push_next(&mut f12)
            .push_next(&mut f13);
        if selected.capabilities.ray_tracing == RayTracingSupport::Available {
            extension_names.extend(RAY_EXTENSIONS.map(CStr::as_ptr));
            info = info.push_next(&mut accel).push_next(&mut ray);
        }
        let info = info.enabled_extension_names(&extension_names);
        drop(surface);
        let raw = unsafe { instance.raw.create_device(selected.physical, &info, None) }
            .map_err(|error| vk_error("vkCreateDevice", error))?;
        let resources = match Resources::new(&instance.raw, &raw, selected.physical) {
            Ok(resources) => resources,
            Err(error) => {
                unsafe { raw.destroy_device(None) };
                return Err(error);
            }
        };
        let ray = (selected.capabilities.ray_tracing == RayTracingSupport::Available)
            .then(|| crate::ray::RayTracing::new(&instance.raw, &raw, selected.physical));
        let swapchain_loader = window
            .is_some()
            .then(|| ash::khr::swapchain::Device::new(&instance.raw, &raw));
        let mut device = Self {
            raw,
            instance,
            physical: selected.physical,
            properties: selected.properties,
            memory: selected.memory,
            capabilities: selected.capabilities,
            resources: Some(resources),
            commands: None,
            bindless: None,
            ray,
            swapchain_loader,
            swapchains: Vec::new(),
            retirement: Retirement::default(),
            counts: Cell::default(),
        };
        device.commands = Some(CommandSlots::new(
            &device.raw,
            &families,
            options.frame_slots,
        )?);
        device.bindless = Some(Bindless::new(
            &device.raw,
            device.capabilities.bindless,
            selected.update_unused,
        )?);
        device.counts.set(ObjectCounts {
            descriptor_pools: 1,
            ..Default::default()
        });
        Ok(device)
    }

    pub fn capabilities(&self) -> &DeviceCapabilities {
        &self.capabilities
    }

    pub fn validation_status(&self) -> ValidationStatus {
        self.instance.validation
    }

    pub fn diagnostics(&self) -> Arc<DiagnosticLog> {
        self.instance.log.clone()
    }

    pub fn object_counts(&self) -> ObjectCounts {
        self.counts.get()
    }

    pub(crate) fn resources(&self) -> &Resources {
        self.resources.as_ref().unwrap()
    }

    pub(crate) fn resources_mut(&mut self) -> &mut Resources {
        self.resources.as_mut().unwrap()
    }
}

impl Drop for VulkanDevice {
    fn drop(&mut self) {
        for index in 0..self.swapchains.len() {
            let _ = self.drain_acquire(index);
        }
        unsafe {
            let _ = self.raw.device_wait_idle();
            while !self.swapchains.is_empty() {
                self.free_swapchain(self.swapchains.len() - 1);
            }
            self.release_after_idle();
            for timeline in self.retirement.timelines.drain() {
                self.raw.destroy_semaphore(timeline.raw, None);
            }
            let pipelines = self.retirement.pipelines.drain().collect::<Vec<_>>();
            for pipeline in pipelines {
                self.free_pipeline(pipeline);
            }
            let accelerations = self
                .retirement
                .tlases
                .drain()
                .chain(self.retirement.blases.drain())
                .collect::<Vec<_>>();
            for acceleration in accelerations {
                self.free_acceleration(acceleration);
            }
            for pool in self.retirement.queries.drain() {
                self.raw.destroy_query_pool(pool.raw, None);
            }
            drop(self.commands.take());
            if let Some(mut resources) = self.resources.take() {
                resources.clear(&self.raw);
            }
            drop(self.bindless.take());
            self.raw.destroy_device(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(kind: vk::PhysicalDeviceType, ray_tracing: RayTracingSupport) -> Candidate {
        let queue = QueueInfo {
            group: 0,
            timestamp_bits: 64,
        };
        Candidate {
            physical: vk::PhysicalDevice::null(),
            properties: vk::PhysicalDeviceProperties::default().device_type(kind),
            memory: vk::PhysicalDeviceMemoryProperties::default(),
            uuid: [0; vk::UUID_SIZE],
            capabilities: DeviceCapabilities {
                adapter_name: format!("{kind:?}"),
                api_version: [1, 3, 0],
                device_local_bytes: 1024,
                queues: QueueTopology {
                    graphics: queue,
                    compute: queue,
                    transfer: queue,
                },
                bindless: BindlessLimits::MAX,
                ray_tracing,
            },
            update_unused: true,
        }
    }

    #[test]
    fn selection_prefers_discrete_and_ray_tracing_independently_of_order() {
        let no_rays = RayTracingSupport::Unavailable(vec!["rayTracingPipeline".into()]);
        let integrated = candidate(vk::PhysicalDeviceType::INTEGRATED_GPU, no_rays.clone());
        let discrete = candidate(vk::PhysicalDeviceType::DISCRETE_GPU, no_rays.clone());
        let discrete_ray = candidate(
            vk::PhysicalDeviceType::DISCRETE_GPU,
            RayTracingSupport::Available,
        );
        for order in [
            [&integrated, &discrete, &discrete_ray],
            [&discrete_ray, &discrete, &integrated],
        ] {
            assert!(std::ptr::eq(
                order.into_iter().max_by_key(|gpu| gpu.score()).unwrap(),
                &discrete_ray
            ));
        }
        assert_eq!(
            [discrete, integrated]
                .into_iter()
                .max_by_key(Candidate::score)
                .unwrap()
                .capabilities
                .ray_tracing,
            no_rays
        );
        assert!(check_version(vk::API_VERSION_1_2).is_err());
        assert!(check_version(vk::API_VERSION_1_3).is_ok());
    }

    #[test]
    fn absent_dedicated_families_use_the_shared_graphics_queue() {
        let only = vk::QueueFamilyProperties::default()
            .queue_count(1)
            .queue_flags(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
            .timestamp_valid_bits(48);
        let queues = queue_topology(&[only], |_| true).unwrap();
        assert_eq!(queues.graphics, queues.compute);
        assert_eq!(queues.graphics, queues.transfer);
        assert_eq!(queues.transfer.timestamp_bits, 48);
    }

    #[test]
    #[ignore = "requires Vulkan 1.3 with validation"]
    fn real_device_reports_capabilities_and_validation() {
        let device = VulkanDevice::new(DeviceOptions {
            validation: true,
            ..Default::default()
        })
        .unwrap();
        let log = device.diagnostics();
        let caps = device.capabilities();
        println!("{caps:#?}");
        assert!(!caps.adapter_name.is_empty());
        assert!(caps.api_version >= [1, 3, 0]);
        assert!(caps.bindless.buffers > 0);
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }
}
