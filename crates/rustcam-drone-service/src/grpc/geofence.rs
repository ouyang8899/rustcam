use rustcam_drone_proto::control::geofence_service_server::GeofenceService;
use rustcam_drone_proto::control::{
    DeleteReply, Geofence, GeofenceDeleteRequest, GeofenceList, GeofenceListRequest,
    GeofenceUpsertRequest,
};
use tonic::{Request, Response, Status};

use crate::admin;
use crate::state::DroneState;
use rustcam_drone_core::wire;

pub struct GeofenceServiceImpl {
    state: DroneState,
}

impl GeofenceServiceImpl {
    pub fn new(state: DroneState) -> GeofenceServiceImpl {
        GeofenceServiceImpl { state }
    }
}

#[tonic::async_trait]
impl GeofenceService for GeofenceServiceImpl {
    async fn list_geofences(
        &self,
        request: Request<GeofenceListRequest>,
    ) -> Result<Response<GeofenceList>, Status> {
        let req = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "GeofenceService/ListGeofences",
            &req,
        );
        let only_enabled = req.only_enabled;
        let geofences = admin::list_fences(&self.state)
            .iter()
            .filter(|f| !only_enabled || f.enabled)
            .map(admin::fence_to_proto)
            .collect();
        let resp = GeofenceList { geofences };
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "GeofenceService/ListGeofences",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn create_geofence(
        &self,
        request: Request<GeofenceUpsertRequest>,
    ) -> Result<Response<Geofence>, Status> {
        let req = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "GeofenceService/CreateGeofence",
            &req,
        );
        let fence = req
            .geofence
            .ok_or_else(|| Status::invalid_argument("geofence is required"))?;
        let record = admin::upsert_fence(&self.state, fence, &req.operator)
            .await
            .map_err(Status::invalid_argument)?;
        let resp = admin::fence_to_proto(&record);
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "GeofenceService/CreateGeofence",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn update_geofence(
        &self,
        request: Request<GeofenceUpsertRequest>,
    ) -> Result<Response<Geofence>, Status> {
        let req = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "GeofenceService/UpdateGeofence",
            &req,
        );
        let fence = req
            .geofence
            .ok_or_else(|| Status::invalid_argument("geofence is required"))?;
        if fence.id.trim().is_empty() {
            let status = Status::invalid_argument("geofence id is required for update");
            wire::send(
                wire::SERVICE,
                wire::MEDIA,
                "GeofenceService/UpdateGeofence",
                &status,
            );
            return Err(status);
        }
        let record = admin::upsert_fence(&self.state, fence, &req.operator)
            .await
            .map_err(Status::invalid_argument)?;
        let resp = admin::fence_to_proto(&record);
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "GeofenceService/UpdateGeofence",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn delete_geofence(
        &self,
        request: Request<GeofenceDeleteRequest>,
    ) -> Result<Response<DeleteReply>, Status> {
        let req = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "GeofenceService/DeleteGeofence",
            &req,
        );
        let deleted = admin::delete_fence(&self.state, &req.id, &req.operator)
            .await
            .map_err(Status::internal)?;
        let resp = DeleteReply {
            deleted,
            reason: if deleted {
                String::new()
            } else {
                format!("geofence {} not found", req.id)
            },
        };
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "GeofenceService/DeleteGeofence",
            &resp,
        );
        Ok(Response::new(resp))
    }
}
