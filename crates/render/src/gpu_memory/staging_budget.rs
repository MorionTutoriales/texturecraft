/// Keep successive large uploads inside the host-visible staging heap.
#[derive(Default)]
pub(crate) struct StagingBudget {
    #[cfg(not(target_arch = "wasm32"))]
    staged: usize,
}

impl StagingBudget {
    pub(crate) const BYTES: usize = 8 << 20;

    /// Flush outstanding writes before staging another band. The receiving GPU buffer
    /// or texture may be much larger than one transfer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn before(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, bytes: usize) -> Result<(), String> {
        if self.staged > 0 && self.staged.saturating_add(bytes) > Self::BYTES {
            let submission = queue.submit([]);
            device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).map_err(|error| error.to_string())?;
            self.staged = 0;
        }
        self.staged += bytes;
        Ok(())
    }
}
