use std::sync::Arc;
use std::time::{Duration, Instant};

use rustcam_vision_core::{IngestPayload, TaskPayload};
use tokio_util::sync::CancellationToken;

use super::source::FrameSource;
use crate::engine::{AnalysisEngine, EngineContext};
use crate::frame::Frame;
use crate::report::{build_payload, WindowAccumulator};
use crate::runtime::VisionRuntime;

/// One task pipeline: take frames, sample, analyze, evaluate rules, report, until
/// the source is exhausted or the stop token is cancelled.
pub async fn run_task(
    task: TaskPayload,
    stop: CancellationToken,
    runtime: Arc<VisionRuntime>,
    engine: Arc<dyn AnalysisEngine>,
    source: Arc<dyn FrameSource>,
) -> anyhow::Result<()> {
    // Capture and analysis are synchronous and can block; keep them off the
    // async workers so one stalled source cannot stall the whole runtime.
    tokio::task::spawn_blocking(move || {
        run_loop(&task, &stop, &runtime, engine.as_ref(), source.as_ref())
    })
    .await?
}

fn run_loop(
    task: &TaskPayload,
    stop: &CancellationToken,
    runtime: &Arc<VisionRuntime>,
    engine: &dyn AnalysisEngine,
    source: &dyn FrameSource,
) -> anyhow::Result<()> {
    let mut reader = source.open(task)?;
    let min_interval_ms = (1000.0 / task.sampling.fps.max(0.001)).round() as i64;
    let report_every = Duration::from_secs(runtime.config.report_interval_secs);
    let mut prev: Option<Frame> = None;
    let mut window = WindowAccumulator::default();
    let mut last_emitted: Option<i64> = None;
    let mut last_report = Instant::now();

    loop {
        if stop.is_cancelled() {
            break;
        }
        let Some(frame) = reader.next_frame()? else {
            break;
        };
        if let Some(last) = last_emitted {
            if frame.ts_ms - last < min_interval_ms {
                continue;
            }
        }
        last_emitted = Some(frame.ts_ms);

        let ctx = EngineContext {
            task,
            models: &task.models,
            prev: prev.as_ref(),
        };
        let out = engine.analyze(&frame, &ctx)?;

        // Engines without metric support emit placeholder zeros; evaluating
        // the stock thresholds on them would fire false quality events.
        if engine.capabilities().metrics {
            let now_ms = chrono::Utc::now().timestamp_millis();
            let events = runtime.rules.evaluate(&task.task_id, &out, now_ms);
            if !events.is_empty() {
                dispatch(
                    runtime,
                    build_payload(task, out.metrics.clone(), out.detections.clone(), events),
                );
            }
        }

        window.push_metrics(out.metrics);
        window.push_detections(&out.detections);
        if last_report.elapsed() >= report_every {
            flush(runtime, task, &mut window);
            last_report = Instant::now();
        }

        prev = Some(frame);
    }

    flush(runtime, task, &mut window);
    Ok(())
}

fn flush(runtime: &Arc<VisionRuntime>, task: &TaskPayload, window: &mut WindowAccumulator) {
    if let Some((metrics, detections)) = window.take_window() {
        dispatch(
            runtime,
            build_payload(task, metrics, detections, Vec::new()),
        );
    }
}

/// Reporting runs in a detached task so a slow sink never stalls frame pull;
/// failures are logged instead of tearing down the pipeline.
fn dispatch(runtime: &Arc<VisionRuntime>, payload: IngestPayload) {
    let Some(sink) = runtime.reporter.clone() else {
        return;
    };
    let task_id = payload.task_id.clone();
    tokio::spawn(async move {
        if let Err(e) = sink.report(payload).await {
            tracing::warn!(task_id = %task_id, error = %e, "vision report failed");
        }
    });
}
