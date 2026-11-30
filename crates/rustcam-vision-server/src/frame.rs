use std::sync::Arc;

/// One RGB8 frame. `pixels.len()` always equals `width * height * 3`.
#[derive(Debug, Clone)]
pub struct Frame {
    pub ts_ms: i64,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("pixel buffer length {actual} does not match {width}x{height}x3 = {expected}")]
    LengthMismatch {
        actual: usize,
        expected: usize,
        width: u32,
        height: u32,
    },
    #[error("frame has zero dimension")]
    Empty,
    #[error("frame dimensions {width}x{height} overflow the pixel buffer size")]
    TooLarge { width: u32, height: u32 },
}

impl Frame {
    pub fn rgb8_len(width: u32, height: u32) -> Option<usize> {
        (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(3))
    }

    pub fn rgb8(ts_ms: i64, width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, FrameError> {
        if width == 0 || height == 0 {
            return Err(FrameError::Empty);
        }
        let Some(expected) = Self::rgb8_len(width, height) else {
            return Err(FrameError::TooLarge { width, height });
        };
        if pixels.len() != expected {
            return Err(FrameError::LengthMismatch {
                actual: pixels.len(),
                expected,
                width,
                height,
            });
        }
        Ok(Self {
            ts_ms,
            width,
            height,
            pixels: Arc::new(pixels),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_frame_with_matching_length() {
        let frame = Frame::rgb8(1, 2, 2, vec![0; 12]).unwrap();
        assert_eq!(frame.pixels.len(), 12);
        assert_eq!(frame.width, 2);
    }

    #[test]
    fn rejects_wrong_length() {
        let err = Frame::rgb8(1, 2, 2, vec![0; 11]).unwrap_err();
        assert_eq!(
            err,
            FrameError::LengthMismatch {
                actual: 11,
                expected: 12,
                width: 2,
                height: 2,
            }
        );
    }

    #[test]
    fn rejects_zero_dimension() {
        assert_eq!(Frame::rgb8(1, 0, 2, vec![]).unwrap_err(), FrameError::Empty);
    }

    #[test]
    fn rejects_dimensions_that_overflow_the_pixel_count() {
        let err = Frame::rgb8(1, u32::MAX, u32::MAX, vec![]).unwrap_err();
        assert_eq!(
            err,
            FrameError::TooLarge {
                width: u32::MAX,
                height: u32::MAX
            }
        );
    }
}
