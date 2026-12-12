#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtaskWeight {
    Focused,
    Hard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubtaskRouteChoice {
    Explicit { provider: String, model: String },
    Profile { provider: String, model: String },
    LocalUnavailable,
    Session,
    Rejected(&'static str),
}

pub fn select_subtask_route(
    explicit: Option<(&str, &str)>,
    profile: Option<&str>,
    local_server: Option<(&str, &str)>,
    weight: SubtaskWeight,
) -> SubtaskRouteChoice {
    if let Some((provider, model)) = explicit {
        let provider = provider.trim();
        let model = model.trim();
        if provider.is_empty() || model.is_empty() {
            return SubtaskRouteChoice::Rejected(
                "route provider and model must be nonempty exact configured identities",
            );
        }
        return SubtaskRouteChoice::Explicit {
            provider: provider.to_string(),
            model: model.to_string(),
        };
    }
    if weight == SubtaskWeight::Hard {
        return SubtaskRouteChoice::Session;
    }
    let Some(profile) = profile.map(str::trim).filter(|value| !value.is_empty()) else {
        return SubtaskRouteChoice::Rejected("cheap subtask route is not configured");
    };
    if profile == "local" {
        return match local_server {
            Some((provider, model)) if !provider.trim().is_empty() && !model.trim().is_empty() => {
                SubtaskRouteChoice::Profile {
                    provider: provider.trim().to_string(),
                    model: model.trim().to_string(),
                }
            }
            _ => SubtaskRouteChoice::LocalUnavailable,
        };
    }
    let Some((provider, model)) = profile.split_once('/') else {
        return SubtaskRouteChoice::Rejected("cheap subtask route must be local or provider/model");
    };
    let provider = provider.trim();
    let model = model.trim();
    if provider.is_empty() || model.is_empty() {
        return SubtaskRouteChoice::Rejected("cheap subtask route must be local or provider/model");
    }
    SubtaskRouteChoice::Profile {
        provider: provider.to_string(),
        model: model.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_tasks_keep_the_session_model_when_a_cheap_profile_is_configured() {
        let choice = select_subtask_route(
            None,
            Some("local"),
            Some(("local-managed-9", "demo")),
            SubtaskWeight::Hard,
        );
        assert_eq!(choice, SubtaskRouteChoice::Session);
        let named = select_subtask_route(
            None,
            Some("deepseek/deepseek-chat"),
            None,
            SubtaskWeight::Hard,
        );
        assert_eq!(named, SubtaskRouteChoice::Session);
    }

    #[test]
    fn an_explicit_spawn_route_wins_over_the_profile_and_a_hard_task() {
        let choice = select_subtask_route(
            Some(("  openai-codex  ", " gpt-child ")),
            Some("local"),
            Some(("local-managed-9", "demo")),
            SubtaskWeight::Hard,
        );
        assert_eq!(
            choice,
            SubtaskRouteChoice::Explicit {
                provider: "openai-codex".into(),
                model: "gpt-child".into(),
            }
        );
    }

    #[test]
    fn a_focused_local_profile_uses_the_running_server_or_keeps_the_session() {
        let running = select_subtask_route(
            None,
            Some(" local "),
            Some((" local-managed-9 ", " demo ")),
            SubtaskWeight::Focused,
        );
        assert_eq!(
            running,
            SubtaskRouteChoice::Profile {
                provider: "local-managed-9".into(),
                model: "demo".into(),
            }
        );
        let stopped = select_subtask_route(None, Some("local"), None, SubtaskWeight::Focused);
        assert_eq!(stopped, SubtaskRouteChoice::LocalUnavailable);
        let blank = select_subtask_route(
            None,
            Some("local"),
            Some((" ", "demo")),
            SubtaskWeight::Focused,
        );
        assert_eq!(blank, SubtaskRouteChoice::LocalUnavailable);
    }

    #[test]
    fn a_focused_named_profile_is_opt_in_and_a_missing_profile_is_rejected() {
        let named = select_subtask_route(
            None,
            Some("deepseek/deepseek-chat"),
            Some(("local-managed-9", "demo")),
            SubtaskWeight::Focused,
        );
        assert_eq!(
            named,
            SubtaskRouteChoice::Profile {
                provider: "deepseek".into(),
                model: "deepseek-chat".into(),
            }
        );
        let missing = select_subtask_route(None, None, None, SubtaskWeight::Focused);
        assert_eq!(
            missing,
            SubtaskRouteChoice::Rejected("cheap subtask route is not configured")
        );
        let invalid = select_subtask_route(None, Some("not-a-route"), None, SubtaskWeight::Focused);
        assert_eq!(
            invalid,
            SubtaskRouteChoice::Rejected("cheap subtask route must be local or provider/model")
        );
    }

    #[test]
    fn omitted_opt_in_does_not_select_a_cheaper_route() {
        let choice = select_subtask_route(
            None,
            Some("local"),
            Some(("local-managed-9", "demo")),
            SubtaskWeight::Hard,
        );
        assert_eq!(choice, SubtaskRouteChoice::Session);
        assert!(!matches!(
            choice,
            SubtaskRouteChoice::Profile { .. } | SubtaskRouteChoice::Explicit { .. }
        ));
    }
}
