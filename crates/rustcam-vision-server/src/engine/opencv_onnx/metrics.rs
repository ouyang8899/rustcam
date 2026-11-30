use opencv::core::{self, Mat, Scalar, CV_8UC3};
use opencv::imgproc;
use opencv::prelude::*;
use rustcam_vision_core::IngestMetrics;

use crate::config::Thresholds;
use crate::engine::stats;
use crate::engine::EngineError;
use crate::frame::Frame;

fn mat_from_rgb(frame: &Frame) -> Result<Mat, EngineError> {
    let Some(expected) = Frame::rgb8_len(frame.width, frame.height) else {
        return Err(EngineError::Failed(format!(
            "frame dimensions {}x{} overflow the pixel buffer size",
            frame.width, frame.height
        )));
    };
    if frame.pixels.len() != expected {
        return Err(EngineError::Failed(format!(
            "frame buffer has {} bytes, expected {expected}",
            frame.pixels.len()
        )));
    }
    let mut mat = unsafe { Mat::new_rows_cols(frame.height as i32, frame.width as i32, CV_8UC3) }
        .map_err(|e| EngineError::Failed(format!("alloc mat: {e}")))?;
    {
        let dst = mat
            .data_bytes_mut()
            .map_err(|e| EngineError::Failed(format!("mat bytes: {e}")))?;
        dst.copy_from_slice(frame.pixels.as_slice());
    }
    Ok(mat)
}

fn to_gray(rgb: &Mat) -> Result<Mat, EngineError> {
    let mut gray = Mat::default();
    imgproc::cvt_color(
        rgb,
        &mut gray,
        imgproc::COLOR_RGB2GRAY,
        0,
        core::AlgorithmHint::ALGO_HINT_DEFAULT,
    )
    .map_err(|e| EngineError::Failed(format!("cvt_color: {e}")))?;
    Ok(gray)
}

fn mean_stddev(mat: &Mat) -> Result<(f64, f64), EngineError> {
    let mut mean = Scalar::default();
    let mut stddev = Scalar::default();
    let mask = Mat::default();
    core::mean_std_dev(mat, &mut mean, &mut stddev, &mask)
        .map_err(|e| EngineError::Failed(format!("mean_std_dev: {e}")))?;
    Ok((mean[0], stddev[0]))
}

pub fn compute_metrics(
    frame: &Frame,
    prev: Option<&Frame>,
    thresholds: &Thresholds,
) -> Result<IngestMetrics, EngineError> {
    let rgb = mat_from_rgb(frame)?;
    let gray = to_gray(&rgb)?;
    let gray_bytes = gray
        .data_bytes()
        .map_err(|e| EngineError::Failed(format!("gray bytes: {e}")))?
        .to_vec();

    let (brightness, contrast) = mean_stddev(&gray)?;

    let mut laplacian = Mat::default();
    imgproc::laplacian(
        &gray,
        &mut laplacian,
        core::CV_64F,
        3,
        1.0,
        0.0,
        core::BORDER_DEFAULT,
    )
    .map_err(|e| EngineError::Failed(format!("laplacian: {e}")))?;
    let (_, lap_stddev) = mean_stddev(&laplacian)?;
    let sharpness = lap_stddev * lap_stddev;

    let saturation_stddev = stats::saturation_stddev(frame.pixels.as_slice());
    let black_white = saturation_stddev < thresholds.black_white_saturation_var;

    let (motion, frozen, scene_changed) = match prev {
        Some(prev_frame)
            if prev_frame.width == frame.width && prev_frame.height == frame.height =>
        {
            let prev_rgb = mat_from_rgb(prev_frame)?;
            let prev_gray = to_gray(&prev_rgb)?;
            let prev_gray_bytes = prev_gray
                .data_bytes()
                .map_err(|e| EngineError::Failed(format!("prev gray bytes: {e}")))?
                .to_vec();
            let mut diff = Mat::default();
            core::absdiff(&gray, &prev_gray, &mut diff)
                .map_err(|e| EngineError::Failed(format!("absdiff: {e}")))?;
            let (diff_mean, _) = mean_stddev(&diff)?;
            let motion = diff_mean / 255.0;
            let frozen = diff_mean < thresholds.freeze_diff_max;
            let corr = stats::hist_correlation(&gray_bytes, &prev_gray_bytes);
            (motion, frozen, corr < thresholds.scene_change_corr_min)
        }
        _ => (0.0, false, false),
    };

    let occlusion_ratio =
        stats::featureless_block_ratio(&gray_bytes, frame.width, frame.height, 16, 3.0);
    let occluded = occlusion_ratio > thresholds.occlusion_ratio_max;

    let (vertical, horizontal) = stats::edge_energies(&gray_bytes, frame.width, frame.height);
    let rotation_deg = stats::rotation_from_edges(vertical, horizontal);

    Ok(IngestMetrics {
        width: frame.width,
        height: frame.height,
        fps: 0.0,
        bitrate_kbps: 0,
        brightness,
        contrast,
        sharpness,
        black_white,
        frozen,
        occluded,
        motion,
        scene_changed,
        rotation_deg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_white_threshold_uses_saturation_variance() {
        let thresholds = Thresholds::default();
        let gray_rgb = vec![120u8; 30];
        assert!(stats::saturation_stddev(&gray_rgb) < thresholds.black_white_saturation_var);
        let colorful = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128];
        assert!(stats::saturation_stddev(&colorful) >= thresholds.black_white_saturation_var);
    }
}
