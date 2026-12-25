use std::sync::atomic::{AtomicBool, Ordering};

use wgpu::{
    Adapter, AdapterInfo, Backends, Device, DeviceDescriptor, DeviceType, Instance,
    InstanceDescriptor, Limits, MemoryHints, Queue,
};

use crate::{GpuError, preferred_wgpu_backends};

#[derive(Debug, Clone)]
pub struct SelectedAdapterMeta {
    pub name: String,
    pub backend: String,
    pub device_type: DeviceType,
    pub vendor_id: u32,
    pub device_id: u32,
    pub adapter_index: i32,
}

pub struct GpuContext {
    pub instance: Instance,
    pub adapter: Adapter,
    pub adapter_meta: SelectedAdapterMeta,
    pub device: Device,
    pub queue: Queue,
    device_lost: AtomicBool,
}

impl GpuContext {
    pub async fn new_headless() -> Result<Self, GpuError> {
        let backends = preferred_wgpu_backends();
        let mut desc = InstanceDescriptor::new_without_display_handle();
        desc.backends = backends;
        let instance = Instance::new(desc);

        let (adapter, adapter_index) = select_best_adapter(&instance, backends).await?;
        let info = adapter.get_info();
        let adapter_meta = adapter_meta_from_info(&info, adapter_index);

        let mut limits = Limits::default();
        let supported = adapter.limits();
        limits.max_texture_dimension_2d = supported.max_texture_dimension_2d.min(8192);
        limits.max_storage_textures_per_shader_stage =
            supported.max_storage_textures_per_shader_stage.clamp(4, 8);

        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                label: Some("vel-gpu-device"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                required_limits: limits,
                memory_hints: MemoryHints::Performance,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                ..Default::default()
            })
            .await
            .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;

        Ok(Self {
            instance,
            adapter,
            adapter_meta,
            device,
            queue,
            device_lost: AtomicBool::new(false),
        })
    }

    pub fn new_headless_blocking() -> Result<Self, GpuError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
        rt.block_on(Self::new_headless())
    }

    pub fn mark_device_lost(&self) {
        self.device_lost.store(true, Ordering::Release);
    }

    pub fn is_device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    pub fn wait_idle(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
}

pub async fn select_best_adapter(
    instance: &Instance,
    backends: Backends,
) -> Result<(Adapter, i32), GpuError> {
    let adapters = instance.enumerate_adapters(backends).await;
    if adapters.is_empty() {
        return Err(GpuError::AdapterNotFound);
    }

    let mut ranked: Vec<(usize, i32, Adapter)> = adapters
        .into_iter()
        .enumerate()
        .map(|(idx, adapter)| {
            let info = adapter.get_info();
            let score = adapter_priority_score(&info);
            (idx, score, adapter)
        })
        .collect();

    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let (best_idx, _, best_adapter) = ranked.remove(0);
    Ok((best_adapter, best_idx as i32))
}

fn adapter_priority_score(info: &AdapterInfo) -> i32 {
    let type_score = match info.device_type {
        DeviceType::DiscreteGpu => 1000,
        DeviceType::IntegratedGpu => 500,
        DeviceType::VirtualGpu => 200,
        DeviceType::Cpu => 50,
        DeviceType::Other => 100,
    };
    let backend_score = match info.backend {
        wgpu::Backend::Metal | wgpu::Backend::Dx12 => 200,
        wgpu::Backend::Vulkan => 150,
        _ => 10,
    };
    type_score + backend_score
}

fn adapter_meta_from_info(info: &AdapterInfo, adapter_index: i32) -> SelectedAdapterMeta {
    SelectedAdapterMeta {
        name: info.name.clone(),
        backend: format!("{:?}", info.backend),
        device_type: info.device_type,
        vendor_id: info.vendor,
        device_id: info.device,
        adapter_index,
    }
}
