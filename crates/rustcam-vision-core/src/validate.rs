use crate::dto::{TaskPayload, TaskSource};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaskValidationError {
    #[error("task_id is empty")]
    EmptyTaskId,
    #[error("kind does not match source")]
    KindMismatch,
    #[error("rtsp_url must start with rtsp://")]
    InvalidRtspUrl,
    #[error("file_url must start with http:// or https://")]
    InvalidFileUrl,
    #[error("engine id is empty")]
    EmptyEngine,
    #[error("sampling.fps must be > 0")]
    InvalidFps,
    #[error("input_size must be within 32..=4096 and a multiple of 32")]
    InvalidInputSize,
    #[error("device_tag is empty")]
    EmptyDeviceTag,
    #[error("channel_tag is empty")]
    EmptyChannelTag,
}

impl TaskPayload {
    pub fn validate(&self) -> Result<(), TaskValidationError> {
        if self.task_id.trim().is_empty() {
            return Err(TaskValidationError::EmptyTaskId);
        }
        if self.kind != self.source.kind() {
            return Err(TaskValidationError::KindMismatch);
        }
        match &self.source {
            TaskSource::Live { rtsp_url } => {
                if !rtsp_url.starts_with("rtsp://") {
                    return Err(TaskValidationError::InvalidRtspUrl);
                }
            }
            TaskSource::File { file_url, .. } => {
                if !(file_url.starts_with("http://") || file_url.starts_with("https://")) {
                    return Err(TaskValidationError::InvalidFileUrl);
                }
            }
        }
        if self.engine.trim().is_empty() {
            return Err(TaskValidationError::EmptyEngine);
        }
        if self.sampling.fps.is_nan() || self.sampling.fps <= 0.0 {
            return Err(TaskValidationError::InvalidFps);
        }
        if let Some([width, height]) = self.input_size {
            let valid = |value: u32| (32..=4096).contains(&value) && value.is_multiple_of(32);
            if !valid(width) || !valid(height) {
                return Err(TaskValidationError::InvalidInputSize);
            }
        }
        if self.target.device_tag.trim().is_empty() {
            return Err(TaskValidationError::EmptyDeviceTag);
        }
        if self.target.channel_tag.trim().is_empty() {
            return Err(TaskValidationError::EmptyChannelTag);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{Sampling, TaskKind, TaskTarget};

    fn live_task() -> TaskPayload {
        TaskPayload {
            task_id: "t-1".into(),
            kind: TaskKind::Live,
            target: TaskTarget {
                device_tag: "dev-1".into(),
                channel_tag: "ch-1".into(),
                ..Default::default()
            },
            source: TaskSource::Live {
                rtsp_url: "rtsp://127.0.0.1:554/live/a_b".into(),
            },
            engine: "noop".into(),
            models: vec![],
            input_size: None,
            sampling: Sampling::default(),
            priority: 0,
        }
    }

    #[test]
    fn valid_live_task_passes() {
        assert!(live_task().validate().is_ok());
    }

    #[test]
    fn empty_task_id_is_rejected() {
        let mut task = live_task();
        task.task_id = "  ".into();
        assert_eq!(task.validate(), Err(TaskValidationError::EmptyTaskId));
    }

    #[test]
    fn kind_must_match_source() {
        let mut task = live_task();
        task.kind = TaskKind::File;
        assert_eq!(task.validate(), Err(TaskValidationError::KindMismatch));
    }

    #[test]
    fn live_source_requires_rtsp_scheme() {
        let mut task = live_task();
        task.source = TaskSource::Live {
            rtsp_url: "http://127.0.0.1/stream".into(),
        };
        assert_eq!(task.validate(), Err(TaskValidationError::InvalidRtspUrl));
    }

    #[test]
    fn file_source_requires_http_scheme() {
        let mut task = live_task();
        task.kind = TaskKind::File;
        task.source = TaskSource::File {
            file_url: "ftp://host/a.mp4".into(),
            start_time: None,
            end_time: None,
        };
        assert_eq!(task.validate(), Err(TaskValidationError::InvalidFileUrl));
    }

    #[test]
    fn non_positive_fps_is_rejected() {
        let mut task = live_task();
        task.sampling = Sampling { fps: 0.0 };
        assert_eq!(task.validate(), Err(TaskValidationError::InvalidFps));
    }

    #[test]
    fn empty_channel_tag_is_rejected() {
        let mut task = live_task();
        task.target.channel_tag = String::new();
        assert_eq!(task.validate(), Err(TaskValidationError::EmptyChannelTag));
    }

    #[test]
    fn valid_input_size_passes() {
        let mut task = live_task();
        task.input_size = Some([640, 384]);
        assert!(task.validate().is_ok());
    }

    #[test]
    fn input_size_must_be_multiple_of_32() {
        let mut task = live_task();
        task.input_size = Some([630, 640]);
        assert_eq!(task.validate(), Err(TaskValidationError::InvalidInputSize));
    }

    #[test]
    fn input_size_must_be_in_range() {
        let mut task = live_task();
        task.input_size = Some([0, 640]);
        assert_eq!(task.validate(), Err(TaskValidationError::InvalidInputSize));
        task.input_size = Some([640, 4128]);
        assert_eq!(task.validate(), Err(TaskValidationError::InvalidInputSize));
    }
}
