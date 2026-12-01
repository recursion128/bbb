use anyhow::Result;
use bbb_protocol::packets::{self, PlayClientbound, Transfer};

use crate::{
    event_stream::{emit, should_forward_resource_pack_push, EventStreamContext},
    session::PlayPacketStep,
    types::{NetEvent, ServerResourcePackPolicy},
};

// Keep single-packet NetEvent emission inline without heap allocation.
#[allow(clippy::large_enum_variant)]
enum PlayStepEvents {
    None,
    One(NetEvent),
    Two(NetEvent, NetEvent),
}

impl PlayStepEvents {
    fn into_iter(self) -> PlayStepEventsIter {
        match self {
            Self::None => PlayStepEventsIter {
                first: None,
                second: None,
            },
            Self::One(first) => PlayStepEventsIter {
                first: Some(first),
                second: None,
            },
            Self::Two(first, second) => PlayStepEventsIter {
                first: Some(first),
                second: Some(second),
            },
        }
    }
}

struct PlayStepEventsIter {
    first: Option<NetEvent>,
    second: Option<NetEvent>,
}

impl Iterator for PlayStepEventsIter {
    type Item = NetEvent;

    fn next(&mut self) -> Option<Self::Item> {
        self.first.take().or_else(|| self.second.take())
    }
}

impl EventStreamContext {
    pub(super) async fn handle_play_packet(
        &mut self,
        packet: PlayClientbound,
    ) -> Result<Option<Transfer>> {
        self.handle_play_packet_with_resource_pack_policy(packet, ServerResourcePackPolicy::Decline)
            .await
    }

    pub(super) async fn handle_play_packet_with_resource_pack_policy(
        &mut self,
        packet: PlayClientbound,
        resource_pack_policy: ServerResourcePackPolicy,
    ) -> Result<Option<Transfer>> {
        let (transfer, events) = self
            .step_play_packet_events(packet, resource_pack_policy)
            .await?;
        for event in events.into_iter() {
            emit(&self.events, event).await?;
        }
        Ok(transfer)
    }

    /// Steps every packet in a completed delimiter bundle and emits all
    /// resulting gameplay events as one atomic [`NetEvent::PlayBundle`]
    /// (Vanilla `ClientPacketListener.java:2441-2447`).
    pub(super) async fn handle_play_bundle_with_resource_pack_policy(
        &mut self,
        packets: Vec<PlayClientbound>,
        resource_pack_policy: ServerResourcePackPolicy,
    ) -> Result<Option<Transfer>> {
        let mut transfer = None;
        let mut bundle_events = Vec::with_capacity(packets.len());
        for packet in packets {
            let events = if transfer.is_some() {
                if matches!(
                    &packet,
                    PlayClientbound::StoreCookie(_) | PlayClientbound::Transfer(_)
                ) {
                    let (next, events) = self
                        .step_play_packet_events(packet, ServerResourcePackPolicy::Decline)
                        .await?;
                    if let Some(next) = next {
                        transfer = Some(next);
                    }
                    events
                } else {
                    PlayStepEvents::None
                }
            } else {
                let (next, events) = self
                    .step_play_packet_events(packet, resource_pack_policy)
                    .await?;
                transfer = next;
                events
            };
            bundle_events.extend(events.into_iter());
        }
        if !bundle_events.is_empty() {
            emit(&self.events, NetEvent::PlayBundle(bundle_events)).await?;
        }
        Ok(transfer)
    }

    async fn step_play_packet_events(
        &mut self,
        packet: PlayClientbound,
        resource_pack_policy: ServerResourcePackPolicy,
    ) -> Result<(Option<Transfer>, PlayStepEvents)> {
        let mut transfer = None;
        let events = match self
            .session
            .step_play_packet(packet, resource_pack_policy)
            .await?
        {
            PlayPacketStep::Handled
            | PlayPacketStep::ChunkBatchStart
            | PlayPacketStep::ChunkBatchFinished { .. } => PlayStepEvents::None,
            PlayPacketStep::CookieRequest {
                key,
                response_payload_present,
            } => PlayStepEvents::One(NetEvent::CookieRequest {
                key,
                response_payload_present,
            }),
            PlayPacketStep::StoreCookie {
                key,
                payload_len,
                stored_cookie_count,
            } => PlayStepEvents::One(NetEvent::StoreCookie {
                key,
                payload_len,
                stored_cookie_count,
            }),
            PlayPacketStep::StartConfiguration => {
                // The canonical world flushes its pending chat acknowledgement
                // and answers with NetCommand::AcknowledgeConfiguration; the
                // event stream pauses inbound packet reads until that answer
                // switches the protocol state to Configuration.
                PlayStepEvents::One(NetEvent::StartConfiguration)
            }
            PlayPacketStep::ResourcePackPush { update, action } => {
                let pack_id = update.id;
                let status_event = match action {
                    Some(action) => NetEvent::ResourcePackResponse {
                        id: pack_id,
                        action,
                    },
                    None => NetEvent::ResourcePackPrompt { id: pack_id },
                };
                if should_forward_resource_pack_push(update.required, action) {
                    PlayStepEvents::Two(
                        NetEvent::Play(PlayClientbound::ResourcePackPush(update)),
                        status_event,
                    )
                } else {
                    PlayStepEvents::One(status_event)
                }
            }
            PlayPacketStep::Transfer(update) => {
                transfer = Some(update.clone());
                PlayStepEvents::One(NetEvent::Play(PlayClientbound::Transfer(update)))
            }
            PlayPacketStep::PlayerPosition(update) => {
                // The canonical world applies the correction and answers with
                // NetCommand::AcceptTeleport; until then outgoing player moves
                // are gated while the connection keeps reading packets, so a
                // slow canonical apply cannot stall keep-alives or leak stale
                // pre-teleport positions.
                self.pending_teleports += 1;
                PlayStepEvents::One(NetEvent::PlayerPosition { update })
            }
            PlayPacketStep::PlayerRotation(update) => {
                PlayStepEvents::One(NetEvent::Play(PlayClientbound::PlayerRotation(update)))
            }
            PlayPacketStep::SetHeldSlot(update) => {
                PlayStepEvents::One(NetEvent::Play(PlayClientbound::SetHeldSlot(update)))
            }
            PlayPacketStep::Unknown { packet_id, len } => {
                PlayStepEvents::One(NetEvent::UnsupportedPacket {
                    state: self.state,
                    packet_id,
                    len,
                })
            }
            PlayPacketStep::PassThrough(packet) => PlayStepEvents::One(NetEvent::Play(packet)),
        };
        Ok((transfer, events))
    }

    pub(super) async fn accept_teleport(
        &mut self,
        command: crate::types::AcceptTeleportCommand,
    ) -> Result<()> {
        self.session.accept_teleport(command).await
    }

    pub(super) async fn acknowledge_player_rotation(
        &mut self,
        y_rot: f32,
        x_rot: f32,
    ) -> Result<()> {
        self.session.acknowledge_player_rotation(y_rot, x_rot).await
    }

    pub(super) async fn acknowledge_start_configuration_with_chat(
        &mut self,
        pending_chat_acknowledgement: Option<packets::ChatAcknowledgement>,
    ) -> Result<()> {
        self.session
            .acknowledge_start_configuration_with_chat(pending_chat_acknowledgement)
            .await?;
        self.session.conn.flush().await?;
        self.session.conn.touch_inbound_deadline();
        emit(&self.events, NetEvent::StateChanged { state: self.state }).await
    }

    #[cfg(test)]
    pub(super) async fn acknowledge_start_configuration(&mut self) -> Result<()> {
        self.acknowledge_start_configuration_with_chat(None).await
    }
}
