//! A sample is delivered by the supervisor only if its generation and session
//! still match after the asynchronous kernel call.
use super::{endpoints, viewer};
use crate::{api::DiagnosticSelection, supervisor::*};
impl Supervisor {
    fn diagnostic_live(&self, epoch: Epoch) -> Result<&Live, ErrorDetail> {
        if self.status.epoch != epoch.0 {
            return Err(error(
                ErrorCode::InstanceBusy,
                "Diagnostic epoch changed",
                self.id.as_str(),
            ));
        }
        let Phase::Live(live) = &self.phase else {
            return Err(unavailable(&self.id));
        };
        if !live.basic
            || live.epoch != epoch
            || self.status.management() != ManagementAccess::Available
            || live.fence_lost != 0
            || live.fence_unverifiable != 0
            || (live.inputs.guard == ManagementGuard::Fence && !live.fence_ok)
        {
            return Err(unavailable(&self.id));
        }
        Ok(live)
    }

    pub(in crate::supervisor) fn start_diagnostic(
        &self,
        epoch: Epoch,
        selection: DiagnosticSelection,
        reply: Reply<QueryResponse>,
        completed: mpsc::UnboundedSender<SupCmd>,
    ) {
        let session = match self
            .diagnostic_live(epoch)
            .and_then(|live| live.session.clone().ok_or_else(|| unavailable(&self.id)))
        {
            Ok(s) => s,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };

        let id = self.id.clone();
        tokio::spawn(async move {
            if reply.is_closed() {
                return;
            }
            let sample = async {
                match selection {
                    DiagnosticSelection::Viewer(kind) => session.query(kind).await,
                    DiagnosticSelection::Endpoints { kind, peer_id } => {
                        session.query_endpoints(kind, peer_id).await
                    }
                }
                .map_err(|_| unavailable(&id))
            };
            let result = tokio::time::timeout(Duration::from_secs(8), sample)
                .await
                .unwrap_or_else(|_| Err(unavailable(&id)));
            let cmd = SupCmd::DiagnosticReady {
                epoch,
                selection,
                session,
                result,
                reply,
            };
            if let Err(mpsc::error::SendError(SupCmd::DiagnosticReady { reply, .. })) =
                completed.send(cmd)
            {
                let _ = reply.send(Err(error(
                    ErrorCode::InstanceBusy,
                    "Diagnostic epoch ended",
                    id.as_str(),
                )));
            }
        });
    }

    pub(in crate::supervisor) fn finish_diagnostic(
        &self,
        epoch: Epoch,
        selection: DiagnosticSelection,
        session: &Arc<dyn CoreSession>,
        result: Result<QueryResponse, ErrorDetail>,
    ) -> Result<QueryResponse, ErrorDetail> {
        let live = self.diagnostic_live(epoch)?;
        if !live
            .session
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(error(
                ErrorCode::InstanceBusy,
                "Diagnostic session changed",
                self.id.as_str(),
            ));
        }
        let mut response = result?;
        response.epoch = epoch.0;
        if response.at_unix_ms == 0 {
            response.at_unix_ms = self.ctx.deps.clock.wall_now().as_millisecond();
        }
        let valid = match selection {
            DiagnosticSelection::Viewer(kind @ (QueryKind::AclHits | QueryKind::PortalDevices)) => {
                viewer(&mut response, kind, &live.inputs.spec, &self.secrets)
            }
            DiagnosticSelection::Viewer(kind) => {
                self.secrets.redact_query(&mut response);
                crate::service::diagnostics::check_viewer_result(kind, &response).is_ok()
            }
            DiagnosticSelection::Endpoints { kind, peer_id } => {
                endpoints(&mut response, kind, peer_id)
            }
        };
        if valid {
            Ok(response)
        } else {
            Err(unavailable(&self.id))
        }
    }
}
