use crate::error::{LithiumError, Result};
use crate::model::DeploymentState;

/// Validate a deployment state transition.
///
/// Every state change in the deployment engine goes through this function so
/// that impossible transitions are rejected and covered by unit tests.
pub fn can_transition(from: DeploymentState, to: DeploymentState) -> bool {
    use DeploymentState::*;
    if from == to {
        return false;
    }
    match from {
        Queued => matches!(to, Preparing | Cancelled | Failed),
        Preparing => matches!(to, Cloning | Detecting | Deploying | Failed | Cancelled),
        Cloning => matches!(to, Detecting | Failed | Cancelled),
        Detecting => matches!(to, Building | Deploying | Failed | Cancelled),
        Building => matches!(to, Deploying | Failed | Cancelled),
        Deploying => matches!(
            to,
            Starting | HealthChecking | Successful | RollingBack | Failed | Cancelled
        ),
        Starting => matches!(
            to,
            HealthChecking | Successful | RollingBack | Failed | Cancelled
        ),
        HealthChecking => matches!(to, Successful | RollingBack | Failed | Cancelled),
        RollingBack => matches!(to, Failed | Cancelled),
        Successful | Failed | Cancelled => false,
    }
}

/// Apply a transition, returning an error for invalid transitions.
pub fn transition(from: DeploymentState, to: DeploymentState) -> Result<DeploymentState> {
    if can_transition(from, to) {
        Ok(to)
    } else {
        Err(LithiumError::Invalid(format!(
            "invalid deployment state transition: {} -> {}",
            from.as_str(),
            to.as_str()
        )))
    }
}

/// States that must not survive a daemon restart as active.
pub fn is_active(state: DeploymentState) -> bool {
    state.is_active()
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeploymentState::*;

    #[test]
    fn happy_path_is_valid() {
        let path = [
            Queued,
            Preparing,
            Cloning,
            Detecting,
            Building,
            Deploying,
            Starting,
            HealthChecking,
            Successful,
        ];
        for pair in path.windows(2) {
            assert!(
                can_transition(pair[0], pair[1]),
                "{} -> {}",
                pair[0].as_str(),
                pair[1].as_str()
            );
        }
    }

    #[test]
    fn terminal_states_are_final() {
        for terminal in [Successful, Failed, Cancelled] {
            for to in [Queued, Preparing, Successful, Failed, Cancelled] {
                assert!(!can_transition(terminal, to));
            }
        }
    }

    #[test]
    fn skipping_steps_is_rejected() {
        assert!(!can_transition(Queued, Successful));
        assert!(!can_transition(Cloning, Starting));
        assert!(!can_transition(Building, Successful));
        assert!(transition(Queued, Successful).is_err());
    }

    #[test]
    fn rollback_is_allowed_after_health_failure() {
        assert!(can_transition(HealthChecking, RollingBack));
        assert!(can_transition(RollingBack, Failed));
        assert!(!can_transition(RollingBack, Successful));
    }

    #[test]
    fn static_deployments_skip_building() {
        assert!(can_transition(Detecting, Deploying));
        assert!(can_transition(Deploying, Successful));
    }
}
