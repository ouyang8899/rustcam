use std::sync::Arc;

use axum::{
    extract::{Path, State},
    Json,
};

use crate::api::response::ApiResponse;
use crate::api::state::FullState;
use crate::domain::video_tour::{CreateTourSchemeRequest, TourScheme, UpdateTourSchemeRequest};
use crate::error::{AppError, Result};

pub async fn list_tour_schemes_handler(
    State(state): State<Arc<FullState>>,
) -> Result<Json<ApiResponse<Vec<TourScheme>>>> {
    let schemes = state.app.registry.tour_scheme_service.list().await?;
    Ok(Json(ApiResponse::success(schemes)))
}

pub async fn get_tour_scheme_handler(
    State(state): State<Arc<FullState>>,
    Path(id): Path<i64>,
) -> Result<Json<ApiResponse<TourScheme>>> {
    let scheme = state
        .app
        .registry
        .tour_scheme_service
        .get(id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("轮询方案 {} 不存在", id)))?;
    Ok(Json(ApiResponse::success(scheme)))
}

pub async fn create_tour_scheme_handler(
    State(state): State<Arc<FullState>>,
    Json(req): Json<CreateTourSchemeRequest>,
) -> Result<Json<ApiResponse<TourScheme>>> {
    let scheme = state.app.registry.tour_scheme_service.create(req).await?;
    Ok(Json(ApiResponse::success(scheme)))
}

pub async fn update_tour_scheme_handler(
    State(state): State<Arc<FullState>>,
    Path(id): Path<i64>,
    Json(req): Json<UpdateTourSchemeRequest>,
) -> Result<Json<ApiResponse<()>>> {
    state
        .app
        .registry
        .tour_scheme_service
        .update(id, req)
        .await?;
    Ok(Json(ApiResponse::success(())))
}

pub async fn delete_tour_scheme_handler(
    State(state): State<Arc<FullState>>,
    Path(id): Path<i64>,
) -> Result<Json<ApiResponse<()>>> {
    state.app.registry.tour_scheme_service.delete(id).await?;
    Ok(Json(ApiResponse::success(())))
}
