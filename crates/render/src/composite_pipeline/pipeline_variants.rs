use super::pipeline_slot::PipelineSlot;

pub(super) struct PipelineVariants {
    pub(super) module: wgpu::ShaderModule,
    pub(super) render: [Option<PipelineSlot>; 2],
    pub(super) prepare: [Option<PipelineSlot>; 2],
}
