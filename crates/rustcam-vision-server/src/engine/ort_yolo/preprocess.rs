use crate::frame::Frame;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Letterbox {
    pub scale: f32,
    pub pad_x: u32,
    pub pad_y: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreprocessError {
    #[error("frame buffer length does not match dimensions")]
    InvalidFrame,
    #[error("target size must be greater than zero")]
    EmptyTarget,
    #[error("target size overflows the tensor buffer")]
    TooLarge,
}

/// Resizes the frame into the model input box while keeping the aspect ratio,
/// padding the remainder with 114. The result is RGB/NCHW/f32 in 0..1.
pub fn letterbox(
    frame: &Frame,
    target_width: u32,
    target_height: u32,
) -> Result<(Vec<f32>, Letterbox), PreprocessError> {
    if target_width == 0 || target_height == 0 {
        return Err(PreprocessError::EmptyTarget);
    }
    let Some(expected) = Frame::rgb8_len(frame.width, frame.height) else {
        return Err(PreprocessError::TooLarge);
    };
    if frame.pixels.len() != expected {
        return Err(PreprocessError::InvalidFrame);
    }
    let src_w = frame.width as f32;
    let src_h = frame.height as f32;
    let scale = (target_width as f32 / src_w).min(target_height as f32 / src_h);
    let new_w = ((src_w * scale).round() as u32).clamp(1, target_width);
    let new_h = ((src_h * scale).round() as u32).clamp(1, target_height);
    let pad_x = (target_width - new_w) / 2;
    let pad_y = (target_height - new_h) / 2;
    let plane = target_width as usize * target_height as usize;
    let mut out = vec![114.0f32 / 255.0; 3 * plane];

    for y in 0..new_h {
        let src_y = (((y as f32 + 0.5) / scale) - 0.5)
            .round()
            .clamp(0.0, src_h - 1.0) as usize;
        for x in 0..new_w {
            let src_x = (((x as f32 + 0.5) / scale) - 0.5)
                .round()
                .clamp(0.0, src_w - 1.0) as usize;
            let src = (src_y * frame.width as usize + src_x) * 3;
            let dst =
                (y as usize + pad_y as usize) * target_width as usize + x as usize + pad_x as usize;
            for channel in 0..3 {
                out[channel * plane + dst] = frame.pixels[src + channel] as f32 / 255.0;
            }
        }
    }

    Ok((
        out,
        Letterbox {
            scale,
            pad_x,
            pad_y,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_converts_rgb_to_nchw_f32() {
        let frame = Frame::rgb8(
            0,
            2,
            2,
            vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
        )
        .unwrap();
        let (data, transform) = letterbox(&frame, 4, 4).unwrap();
        assert_eq!(transform.scale, 2.0);
        assert_eq!(transform.pad_x, 0);
        assert_eq!(transform.pad_y, 0);
        assert_eq!(data.len(), 3 * 4 * 4);
        assert_eq!(data[0], 1.0);
        assert_eq!(data[16], 0.0);
        assert_eq!(data[32], 0.0);
        assert_eq!(data[10], 1.0);
        assert_eq!(data[42], 1.0);
    }

    #[test]
    fn letterbox_pads_with_114() {
        let frame = Frame::rgb8(0, 2, 2, vec![255; 12]).unwrap();
        let (data, transform) = letterbox(&frame, 4, 2).unwrap();
        assert_eq!(transform.scale, 1.0);
        assert_eq!(transform.pad_x, 1);
        assert_eq!(transform.pad_y, 0);
        assert_eq!(data[0], 114.0 / 255.0);
        assert_eq!(data[1], 1.0);
        assert_eq!(data[2], 1.0);
        assert_eq!(data[3], 114.0 / 255.0);
    }

    #[test]
    fn letterbox_rejects_bad_frame_buffer() {
        let frame = Frame {
            ts_ms: 0,
            width: 2,
            height: 2,
            pixels: std::sync::Arc::new(vec![0; 5]),
        };
        assert!(letterbox(&frame, 4, 4).is_err());
    }
}
