//! Thin wrapper over the drone-service gRPC API.
//!
//! The runner drives the platform, not the flight controller: the property
//! under test is that the platform behaves identically whether the vehicle
//! behind it is simulated or real.

use std::time::Duration;

use rustcam_drone_proto::common::{Command, CommandReply, Telemetry};
use rustcam_drone_proto::control::{
    admin_service_client::AdminServiceClient, control_service_client::ControlServiceClient,
    event_service_client::EventServiceClient, geofence_service_client::GeofenceServiceClient,
    query_service_client::QueryServiceClient, AcquireRequest, Alert, AlertListRequest,
    CommandStatus, CommandStatusRequest, DeviceInfo, DeviceRequest, EventMessage, Geofence,
    GeofenceDeleteRequest, GeofenceUpsertRequest, Lease, ReleaseRequest, StateReply, StateRequest,
    SubscribeRequest, TakeoverRequest,
};

/// Stream of platform events.
pub type EventStream = tonic::Streaming<EventMessage>;

/// Platform facade used by the cases.
pub struct PlatformClient {
    pub control: ControlServiceClient<tonic::transport::Channel>,
    pub query: QueryServiceClient<tonic::transport::Channel>,
    pub admin: AdminServiceClient<tonic::transport::Channel>,
    pub geofence: GeofenceServiceClient<tonic::transport::Channel>,
    pub event: EventServiceClient<tonic::transport::Channel>,
    pub endpoint: String,
}

impl PlatformClient {
    /// Connect to the platform's gRPC endpoint.
    pub async fn connect(endpoint: &str) -> anyhow::Result<PlatformClient> {
        let channel = tonic::transport::Channel::from_shared(endpoint.to_string())?
            .connect_timeout(Duration::from_secs(5))
            .connect()
            .await?;
        Ok(PlatformClient {
            control: ControlServiceClient::new(channel.clone()),
            query: QueryServiceClient::new(channel.clone()),
            admin: AdminServiceClient::new(channel.clone()),
            geofence: GeofenceServiceClient::new(channel.clone()),
            event: EventServiceClient::new(channel),
            endpoint: endpoint.to_string(),
        })
    }

    /// Take the flight control lease.
    pub async fn acquire_control(
        &mut self,
        drone_tag: &str,
        operator: &str,
        lease_seconds: i32,
    ) -> anyhow::Result<Lease> {
        let lease = self
            .acquire_control_with_takeover(drone_tag, operator, lease_seconds, true)
            .await?;
        if !lease.granted {
            anyhow::bail!("control lease not granted: {}", lease.reason);
        }
        Ok(lease)
    }

    /// Request the control lease, declaring whether others may take it over.
    ///
    /// The lease is returned as-is: a denied request is a valid outcome the
    /// caller has to inspect (`granted == false`).
    pub async fn acquire_control_with_takeover(
        &mut self,
        drone_tag: &str,
        operator: &str,
        lease_seconds: i32,
        allow_takeover: bool,
    ) -> anyhow::Result<Lease> {
        Ok(self
            .control
            .acquire_control(AcquireRequest {
                drone_tag: drone_tag.to_string(),
                control_type: "flight".to_string(),
                operator: operator.to_string(),
                priority: 0,
                lease_seconds,
                allow_takeover: Some(allow_takeover),
            })
            .await?
            .into_inner())
    }

    /// Answer a pending handover request (`yield` or `reject`).
    pub async fn respond_takeover(
        &mut self,
        drone_tag: &str,
        operator: &str,
        decision: &str,
    ) -> anyhow::Result<Lease> {
        Ok(self
            .control
            .respond_takeover(TakeoverRequest {
                drone_tag: drone_tag.to_string(),
                control_type: "flight".to_string(),
                operator: operator.to_string(),
                decision: decision.to_string(),
            })
            .await?
            .into_inner())
    }

    /// Release the flight control lease.
    pub async fn release_control(&mut self, drone_tag: &str, operator: &str) -> anyhow::Result<()> {
        let reply = self
            .control
            .release_control(ReleaseRequest {
                drone_tag: drone_tag.to_string(),
                control_type: "flight".to_string(),
                operator: operator.to_string(),
            })
            .await?
            .into_inner();
        if !reply.released {
            anyhow::bail!("control lease not released: {}", reply.reason);
        }
        Ok(())
    }

    /// Send a command to the vehicle and wait for the reply.
    pub async fn send_command(&mut self, cmd: Command) -> anyhow::Result<CommandReply> {
        Ok(self.control.send_command(cmd).await?.into_inner())
    }

    /// Latest telemetry, if the vehicle has reported any.
    pub async fn get_telemetry(&mut self, drone_tag: &str) -> anyhow::Result<Option<Telemetry>> {
        let device = self
            .query
            .get_device(DeviceRequest {
                drone_tag: drone_tag.to_string(),
            })
            .await?
            .into_inner();
        Ok(device.last_telemetry)
    }

    /// Alerts recorded for the vehicle.
    pub async fn list_alerts(
        &mut self,
        drone_tag: &str,
        limit: i32,
    ) -> anyhow::Result<Vec<Alert>> {
        Ok(self
            .query
            .list_alerts(AlertListRequest {
                drone_tag: drone_tag.to_string(),
                limit,
            })
            .await?
            .into_inner()
            .alerts)
    }

    /// Create or update a geofence.
    pub async fn upsert_geofence(
        &mut self,
        fence: Geofence,
        operator: &str,
    ) -> anyhow::Result<Geofence> {
        Ok(self
            .geofence
            .update_geofence(GeofenceUpsertRequest {
                geofence: Some(fence),
                operator: operator.to_string(),
            })
            .await?
            .into_inner())
    }

    /// Delete a geofence.
    pub async fn delete_geofence(&mut self, id: &str, operator: &str) -> anyhow::Result<()> {
        self.geofence
            .delete_geofence(GeofenceDeleteRequest {
                id: id.to_string(),
                operator: operator.to_string(),
            })
            .await?;
        Ok(())
    }

    /// Device info as the platform sees it.
    pub async fn get_device(&mut self, drone_tag: &str) -> anyhow::Result<DeviceInfo> {
        Ok(self
            .query
            .get_device(DeviceRequest {
                drone_tag: drone_tag.to_string(),
            })
            .await?
            .into_inner())
    }

    /// Current control state.
    pub async fn get_control_state(&mut self, drone_tag: &str) -> anyhow::Result<StateReply> {
        Ok(self
            .control
            .get_control_state(StateRequest {
                drone_tag: drone_tag.to_string(),
                control_type: "flight".to_string(),
            })
            .await?
            .into_inner())
    }

    /// Command status by command id.
    pub async fn get_command_status(&mut self, cmd_id: &str) -> anyhow::Result<CommandStatus> {
        Ok(self
            .query
            .get_command_status(CommandStatusRequest {
                cmd_id: cmd_id.to_string(),
            })
            .await?
            .into_inner())
    }

    /// Subscribe to platform events for the given vehicles.
    pub async fn subscribe_events(&mut self, drone_tags: Vec<String>) -> anyhow::Result<EventStream> {
        Ok(self
            .event
            .subscribe(SubscribeRequest { drone_tags })
            .await?
            .into_inner())
    }
}
