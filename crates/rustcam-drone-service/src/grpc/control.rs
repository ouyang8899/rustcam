use rustcam_drone_proto::control::control_service_server::ControlService;
use rustcam_drone_proto::control::{
    AcquireRequest, ForceReleaseRequest, Lease, PreemptRequest, ReleaseReply, ReleaseRequest,
    RenewRequest, StateReply, StateRequest, TakeoverRequest,
};
use tonic::{Request, Response, Status};

use crate::control;
use crate::state::DroneState;
use rustcam_drone_core::wire;

pub struct ControlServiceImpl {
    state: DroneState,
}

impl ControlServiceImpl {
    pub fn new(state: DroneState) -> ControlServiceImpl {
        ControlServiceImpl { state }
    }
}

fn to_lease(outcome: &control::LeaseOutcome) -> Lease {
    Lease {
        drone_tag: outcome.lease.drone_tag.clone(),
        control_type: outcome.lease.control_type.clone(),
        holder: outcome.lease.holder.clone(),
        priority: outcome.lease.priority,
        expire_at_ms: outcome.lease.expire_at_ms,
        preempted: outcome.preempted.clone(),
        granted: outcome.granted,
        reason: outcome.reason.clone(),
        allow_takeover: outcome.lease.allow_takeover,
    }
}

#[tonic::async_trait]
impl ControlService for ControlServiceImpl {
    async fn acquire_control(
        &self,
        request: Request<AcquireRequest>,
    ) -> Result<Response<Lease>, Status> {
        let r = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "ControlService/AcquireControl",
            &r,
        );
        // 缺省视为允许接管，保持与改造前一致的行为
        let allow_takeover = r.allow_takeover.unwrap_or(true);
        let outcome = control::acquire(
            &self.state,
            &r.drone_tag,
            &r.control_type,
            &r.operator,
            r.priority,
            r.lease_seconds,
            allow_takeover,
        )
        .await
        .map_err(Status::invalid_argument)?;
        let resp = to_lease(&outcome);
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/AcquireControl",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn release_control(
        &self,
        request: Request<ReleaseRequest>,
    ) -> Result<Response<ReleaseReply>, Status> {
        let r = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "ControlService/ReleaseControl",
            &r,
        );
        let resp = match control::release(
            &self.state,
            &r.drone_tag,
            &r.control_type,
            &r.operator,
            false,
        )
        .await
        {
            Ok(lease) => ReleaseReply {
                released: true,
                reason: format!("released by {}", lease.holder),
            },
            Err(e) => ReleaseReply {
                released: false,
                reason: e,
            },
        };
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/ReleaseControl",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn preempt_control(
        &self,
        request: Request<PreemptRequest>,
    ) -> Result<Response<Lease>, Status> {
        let r = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "ControlService/PreemptControl",
            &r,
        );
        let outcome = control::preempt(
            &self.state,
            &r.drone_tag,
            &r.control_type,
            &r.operator,
            r.priority,
            r.lease_seconds,
        )
        .await
        .map_err(Status::invalid_argument)?;
        let resp = to_lease(&outcome);
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/PreemptControl",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn renew_control(
        &self,
        request: Request<RenewRequest>,
    ) -> Result<Response<Lease>, Status> {
        let r = request.into_inner();
        wire::recv(wire::MEDIA, wire::SERVICE, "ControlService/RenewControl", &r);
        let resp = match control::renew(
            &self.state,
            &r.drone_tag,
            &r.control_type,
            &r.operator,
            r.lease_seconds,
        )
        .await
        {
            Ok(outcome) => to_lease(&outcome),
            Err(e) => Lease {
                drone_tag: r.drone_tag,
                control_type: r.control_type,
                granted: false,
                reason: e,
                ..Default::default()
            },
        };
        wire::send(wire::SERVICE, wire::MEDIA, "ControlService/RenewControl", &resp);
        Ok(Response::new(resp))
    }

    async fn force_release_control(
        &self,
        request: Request<ForceReleaseRequest>,
    ) -> Result<Response<ReleaseReply>, Status> {
        let r = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "ControlService/ForceReleaseControl",
            &r,
        );
        let resp = match control::release(
            &self.state,
            &r.drone_tag,
            &r.control_type,
            &r.operator,
            true,
        )
        .await
        {
            Ok(_) => ReleaseReply {
                released: true,
                reason: "force released".into(),
            },
            Err(e) => ReleaseReply {
                released: false,
                reason: e,
            },
        };
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/ForceReleaseControl",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn get_control_state(
        &self,
        request: Request<StateRequest>,
    ) -> Result<Response<StateReply>, Status> {
        let r = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "ControlService/GetControlState",
            &r,
        );
        let lease = control::get(&self.state, &r.drone_tag, &r.control_type)
            .await
            .map(|l| Lease {
                drone_tag: l.drone_tag,
                control_type: l.control_type,
                holder: l.holder,
                priority: l.priority,
                expire_at_ms: l.expire_at_ms,
                preempted: String::new(),
                granted: true,
                reason: String::new(),
                allow_takeover: l.allow_takeover,
            });
        let pending = control::get_pending(&self.state, &r.drone_tag, &r.control_type)
            .await
            .map(|p| rustcam_drone_proto::control::PendingTakeover {
                requester: p.requester,
                requested_at_ms: p.requested_at_ms,
                expires_at_ms: p.expires_at_ms,
                allow_takeover: p.allow_takeover,
            });
        let resp = StateReply {
            held: lease.is_some(),
            lease,
            pending,
            device_exclusive: control::device_exclusive(&self.state, &r.drone_tag),
        };
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/GetControlState",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn respond_takeover(
        &self,
        request: Request<TakeoverRequest>,
    ) -> Result<Response<Lease>, Status> {
        let r = request.into_inner();
        wire::recv(
            wire::MEDIA,
            wire::SERVICE,
            "ControlService/RespondTakeover",
            &r,
        );
        let outcome = control::respond_takeover(
            &self.state,
            &r.drone_tag,
            &r.control_type,
            &r.operator,
            &r.decision,
        )
        .await
        .map_err(Status::invalid_argument)?;
        let resp = to_lease(&outcome);
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/RespondTakeover",
            &resp,
        );
        Ok(Response::new(resp))
    }

    async fn send_command(
        &self,
        request: Request<rustcam_drone_proto::common::Command>,
    ) -> Result<Response<rustcam_drone_proto::common::CommandReply>, Status> {
        let cmd = request.into_inner();
        wire::recv(wire::MEDIA, wire::SERVICE, "ControlService/SendCommand", &cmd);
        let resp = crate::commands::submit(&self.state, cmd).await;
        wire::send(
            wire::SERVICE,
            wire::MEDIA,
            "ControlService/SendCommand",
            &resp,
        );
        Ok(Response::new(resp))
    }
}
