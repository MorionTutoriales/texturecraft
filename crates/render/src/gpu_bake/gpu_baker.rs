use super::{BakeDevice, GpuScene, err};
use crate::gpu_trace::{STACK, append_bvh_rows, buffer, bvh_row_counts, scoped};
use std::sync::{OnceLock, atomic::AtomicBool};
use texturecraft_bake::{
    BakeError, Progress,
    tracing::{ANY, RayScene, TraceMesh, Tracer},
};

/// The GPU [`Tracer`]. Its device is created on the first bake; without a hardware adapter
/// every bake reports [`BakeError::Tracer`] (and runs on the CPU).
#[derive(Default)]
pub struct GpuBaker {
    gpu: OnceLock<Result<BakeDevice, String>>,
}

impl GpuBaker {
    pub fn new() -> GpuBaker {
        GpuBaker::default()
    }

    pub(super) fn gpu(&self) -> Result<&BakeDevice, BakeError> {
        self.gpu.get_or_init(BakeDevice::new).as_ref().map_err(|e| BakeError::Tracer(e.clone()))
    }
}

impl Tracer for GpuBaker {
    fn name(&self) -> String {
        match self.gpu.get() {
            Some(Ok(g)) => format!("GPU ({})", g.name),
            _ => "GPU".into(),
        }
    }

    fn scene<'a>(&'a self, meshes: &[TraceMesh<'a>]) -> Result<Box<dyn RayScene + 'a>, BakeError> {
        self.upload_scene(meshes, None)
    }

    fn scene_for_bake<'a>(&'a self, meshes: &[TraceMesh<'a>], progress: &'a Progress) -> Result<Box<dyn RayScene + 'a>, BakeError> {
        self.upload_scene(meshes, Some(&progress.cancel))
    }
}

impl GpuBaker {
    fn upload_scene<'a>(&'a self, meshes: &[TraceMesh<'_>], cancel: Option<&'a AtomicBool>) -> Result<Box<dyn RayScene + 'a>, BakeError> {
        let gpu = self.gpu()?;
        let (mut node_rows, mut triangle_rows) = (0usize, 0usize);
        for mesh in meshes {
            if mesh.bvh.depth().is_none_or(|depth| depth >= STACK) {
                return Err(err("a mesh's BVH is too deep for GPU traversal"));
            }

            let (nodes, triangles) = bvh_row_counts(mesh.bvh);
            node_rows = node_rows.saturating_add(nodes);
            triangle_rows = triangle_rows.saturating_add(triangles);
        }

        let largest_buffer_bytes = (node_rows.max(triangle_rows) as u64).saturating_mul(size_of::<[u32; 4]>() as u64);
        if largest_buffer_bytes > gpu.max_buffer() {
            return Err(err(format!("the meshes ({} MiB) exceed this GPU's buffer limit", largest_buffer_bytes / (1024 * 1024))));
        }

        let (mut nodes, mut tris, mut roots) = (Vec::new(), Vec::new(), Vec::with_capacity(meshes.len()));
        nodes.try_reserve_exact(node_rows).map_err(err)?;
        tris.try_reserve_exact(triangle_rows).map_err(err)?;
        for mesh in meshes {
            let root = append_bvh_rows(mesh.bvh, &mut nodes, &mut tris, |triangle| {
                (
                    [mesh.keys.get(triangle).copied().unwrap_or(ANY), u32::from(mesh.backface_culling.get(triangle).copied().unwrap_or(false)), 0],
                    [0, 0, 0, triangle as u32],
                )
            });
            roots.push(root);
        }

        let (nodes, tris) = scoped(&gpu.device, "GPU baking: mesh upload", || {
            (buffer(&gpu.device, "tc_bake_nodes", bytemuck::cast_slice(&nodes)), buffer(&gpu.device, "tc_bake_tris", bytemuck::cast_slice(&tris)))
        })
        .map_err(BakeError::Tracer)?;

        Ok(Box::new(GpuScene { gpu, nodes, tris, roots, buffers: None, cancel }))
    }
}
