#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, TryRecvError};

/// A pipeline awaiting compilation or holding its result
pub(super) enum PipelineSlot {
    Ready(wgpu::ComputePipeline),
    #[cfg(not(target_arch = "wasm32"))]
    Compiling(Receiver<Result<wgpu::ComputePipeline, String>>),
    #[cfg(not(target_arch = "wasm32"))]
    Failed(String),
}

impl PipelineSlot {
    /// The pipeline once compiled (None while it compiles), or why it never will be; `wait`
    /// waits for a compile in flight (a caller that compiles in place, after a pre-warm started
    /// one on a worker thread)
    pub(super) fn ready(&mut self, wait: bool) -> Result<Option<wgpu::ComputePipeline>, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let PipelineSlot::Compiling(compiled) = self {
            let result = if wait { compiled.recv().map_err(|_| TryRecvError::Disconnected) } else { compiled.try_recv() };
            *self = match result {
                Ok(Ok(pipeline)) => PipelineSlot::Ready(pipeline),
                Ok(Err(error)) => PipelineSlot::Failed(error),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => PipelineSlot::Failed("GPU pipeline compilation ended without a result".into()),
            };
        }

        #[cfg(target_arch = "wasm32")]
        let _ = wait;
        match self {
            PipelineSlot::Ready(pipeline) => Ok(Some(pipeline.clone())),
            #[cfg(not(target_arch = "wasm32"))]
            PipelineSlot::Compiling(_) => Ok(None),
            #[cfg(not(target_arch = "wasm32"))]
            PipelineSlot::Failed(error) => Err(error.clone()),
        }
    }
}
