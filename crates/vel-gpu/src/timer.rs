use std::sync::mpsc::{Receiver, channel};

use wgpu::{
    Buffer, BufferAsyncError, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassTimestampWrites, Features, MapMode, PollType, QuerySet, QuerySetDescriptor,
    QueryType,
};

use crate::context::GpuContext;

const MAX_PASSES: u32 = 24;
const BUFFER_BYTES: u64 = MAX_PASSES as u64 * 2 * 8;

pub(crate) struct GpuTimer {
    queries: QuerySet,
    resolved: Buffer,
    readback: Buffer,
    period_ns: f32,
    is_recording: bool,
    used_passes: u32,
    pending: Option<(u32, Receiver<Result<(), BufferAsyncError>>)>,
}

impl GpuTimer {
    pub fn new(ctx: &GpuContext) -> Option<Self> {
        if !ctx.device.features().contains(Features::TIMESTAMP_QUERY) {
            return None;
        }
        let buffer = |label, usage| {
            ctx.device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size: BUFFER_BYTES,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            queries: ctx.device.create_query_set(&QuerySetDescriptor {
                label: Some("vel-frame-timer"),
                ty: QueryType::Timestamp,
                count: MAX_PASSES * 2,
            }),
            resolved: buffer(
                "vel-frame-timer-resolve",
                BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
            ),
            readback: buffer(
                "vel-frame-timer-readback",
                BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            ),
            period_ns: ctx.queue.get_timestamp_period(),
            is_recording: false,
            used_passes: 0,
            pending: None,
        })
    }

    pub fn begin_frame(&mut self) {
        self.is_recording = self.pending.is_none();
        self.used_passes = 0;
    }

    pub fn next_pass(&mut self) -> Option<ComputePassTimestampWrites<'_>> {
        if !self.is_recording || self.used_passes >= MAX_PASSES {
            return None;
        }
        let first = self.used_passes * 2;
        self.used_passes += 1;
        Some(ComputePassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(first),
            end_of_pass_write_index: Some(first + 1),
        })
    }

    pub fn end_frame(&mut self, ctx: &GpuContext) {
        if !std::mem::take(&mut self.is_recording) || self.used_passes == 0 {
            return;
        }
        let queries = self.used_passes * 2;
        let mut encoder = ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-frame-timer-encoder"),
            });
        encoder.resolve_query_set(&self.queries, 0..queries, &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.readback, 0, u64::from(queries) * 8);
        ctx.queue.submit(Some(encoder.finish()));
        let (sender, receiver) = channel();
        self.readback
            .slice(..)
            .map_async(MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.pending = Some((self.used_passes, receiver));
    }

    pub fn poll_frame_us(&mut self, ctx: &GpuContext) -> Option<f32> {
        let (passes, receiver) = self.pending.as_ref()?;
        let _ = ctx.device.poll(PollType::Poll);
        let mapped = receiver.try_recv().ok()?;
        let passes = *passes as usize;
        self.pending = None;
        mapped.ok()?;
        let ticks = self.readback.slice(..).get_mapped_range().ok().map(|view| {
            view.as_chunks::<16>()
                .0
                .iter()
                .take(passes)
                .map(|pair| {
                    let start = u64::from_le_bytes([
                        pair[0], pair[1], pair[2], pair[3], pair[4], pair[5], pair[6], pair[7],
                    ]);
                    let end = u64::from_le_bytes([
                        pair[8], pair[9], pair[10], pair[11], pair[12], pair[13], pair[14],
                        pair[15],
                    ]);
                    end.saturating_sub(start)
                })
                .sum::<u64>()
        });
        self.readback.unmap();
        let ticks = ticks?;
        Some(ticks as f32 * self.period_ns / 1_000.0)
    }
}
