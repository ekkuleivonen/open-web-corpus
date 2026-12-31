use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::policy::SessionPolicy;
use crate::session::{AgentSession, SessionConfig, SessionEvent};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoice {
    pub model: Option<String>,
    pub level: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub levels: Vec<String>,
}

impl ModelChoice {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn is_offered(&self, models: &[ModelInfo]) -> bool {
        let model = models.iter().find(|model| match &self.model {
            Some(id) => model.id == *id,
            None => model.is_default,
        });
        match (model, &self.level) {
            (Some(model), Some(level)) => model.levels.contains(level),
            (Some(_), None) => true,
            (None, _) => self.is_default(),
        }
    }
}

pub async fn list_models(
    data_dir: PathBuf,
    agent_override: Option<String>,
) -> Result<Vec<ModelInfo>, String> {
    let (session, mut events) = AgentSession::start(SessionConfig {
        data_dir,
        agent_override,
        instructions: String::new(),
        policy: SessionPolicy::new(Vec::new()),
    })
    .await?;
    let listed = session.models().await;
    session.close().await;
    listed.map_err(|closed| {
        while let Ok(event) = events.try_recv() {
            if let SessionEvent::TurnError { message } = event {
                return message;
            }
        }
        closed
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use agent_client_protocol::{AcpAgent, AcpAgentConfig};

    use super::*;
    use crate::context::PromptTurn;
    use crate::harness::LaunchPlan;

    const HARNESS: &str = r####"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
LEVELS = {"a": ["low", "medium"], "b": ["medium", "high"]}
model, level = "a", "medium"

def send(**record):
    print(json.dumps(record), flush=True)

def claude(m):
    global model, level
    if m["type"] == "user":
        text = json.dumps([model, level])
        send(type="assistant", message={"content": [{"type": "text", "text": text}]})
        return send(type="result", subtype="success")
    request, response = m["request"], {}
    if request["subtype"] == "initialize":
        models = [{"value": i, "resolvedModel": i, "description": f"Model {i} \u00b7 Words", "supportedEffortLevels": LEVELS[i]} for i in "ab"]
        response = {"models": [{**models[0], "value": "default"}, *models]}
    if request["subtype"] == "set_model":
        model = {"default": "a"}.get(request["model"], request["model"])
    if request["subtype"] == "apply_flag_settings":
        level = request["settings"]["effortLevel"] or "medium"
    send(type="control_response", response={"subtype": "success", "request_id": m["request_id"], "response": response})

def codex(m):
    global model, level
    method, params, result = m["method"], m.get("params", {}), {}
    if method == "thread/start":
        result = {"thread": {"id": "t"}, "model": model, "reasoningEffort": level}
    if method == "model/list":
        result = {"data": [{"model": i, "displayName": f"Model {i}", "hidden": i == "secret", "supportedReasoningEfforts": [{"reasoningEffort": l} for l in LEVELS.get(i, [])]} for i in ["a", "b", "secret"]]}
    if method == "turn/start":
        model, level = params.get("model", model), params.get("effort", level)
        result = {"turn": {"id": "u"}}
    if "id" in m:
        send(id=m["id"], result=result)
    if method == "turn/start":
        send(method="item/agentMessage/delta", params={"threadId": "t", "turnId": "u", "itemId": "i", "delta": json.dumps([model, level])})
        send(method="turn/completed", params={"threadId": "t", "turn": {"id": "u", "status": "completed"}})

def pi(m):
    global model, level
    data = {}
    if m["type"] == "get_available_models":
        known = {"off": None, "minimal": None, "low": None, "high": None}
        data = {"models": [{"provider": "p", "id": i, "name": f"Model {i}", "reasoning": True,
                            "thinkingLevelMap": {k: v for k, v in known.items() if k not in LEVELS[i]}} for i in "ab"]}
    if m["type"] == "get_state":
        data = {"model": {"provider": "p", "id": model}, "thinkingLevel": level}
    if m["type"] == "set_model":
        model = m["modelId"]
    if m["type"] == "set_thinking_level":
        level = m["level"]
    send(type="response", id=m.get("id"), success=True, data=data)
    if m["type"] == "prompt":
        send(type="message_update", assistantMessageEvent={"type": "text_delta", "delta": json.dumps([model, level])})
        send(type="agent_settled", aborted=False)

def acp(m):
    global model, level
    method, params, result = m["method"], m.get("params", {}), {}
    if method == "session/set_config_option":
        if params["configId"] == "m":
            model = params["value"]
        else:
            level = params["value"]
    options = [
        {"id": i, "name": i, "category": c, "type": "select", "currentValue": v, "options": [{"value": o, "name": f"Model {o}"} for o in values]}
        for i, c, v, values in [("m", "model", model, "ab"), ("l", "thought_level", level, LEVELS[model])]
    ]
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {}}
    if method == "session/new":
        result = {"sessionId": "s", "configOptions": options}
    if method == "session/set_config_option":
        result = {"configOptions": options}
    if method == "session/prompt":
        text = {"type": "text", "text": json.dumps([model, level])}
        send(jsonrpc="2.0", method="session/update", params={"sessionId": "s", "update": {"sessionUpdate": "agent_message_chunk", "content": text}})
        result = {"stopReason": "end_turn"}
    if "id" in m:
        send(jsonrpc="2.0", id=m["id"], result=result)

handle = claude if "--print" in args else codex if "app-server" in args else pi if "rpc" in args else acp
for line in sys.stdin:
    handle(json.loads(line))
"####;

    #[tokio::test]
    async fn every_harness_lists_its_models_and_switches_before_the_next_message() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("harness");
        fs::write(&cli, HARNESS).unwrap();
        fs::set_permissions(&cli, Permissions::from_mode(0o755)).unwrap();
        let path_env = std::env::var_os("PATH").unwrap_or_default();
        let plans = [
            (
                "",
                LaunchPlan::Claude {
                    cli: cli.clone(),
                    path_env: path_env.clone(),
                },
            ),
            (
                "",
                LaunchPlan::Codex {
                    cli: cli.clone(),
                    path_env: path_env.clone(),
                },
            ),
            (
                "p/",
                LaunchPlan::Pi {
                    cli: cli.clone(),
                    path_env,
                },
            ),
            (
                "",
                LaunchPlan::Acp {
                    harness_id: "antigravity".into(),
                    display_name: "Antigravity".into(),
                    agent: AcpAgent::new(AcpAgentConfig::new(cli)),
                },
            ),
        ];
        for (prefix, plan) in plans {
            let (session, mut events) = AgentSession::start_with_plan(
                SessionConfig {
                    data_dir: dir.path().to_path_buf(),
                    agent_override: None,
                    instructions: String::new(),
                    policy: SessionPolicy::new(Vec::new()),
                },
                plan,
            )
            .await
            .unwrap();
            let id = |model: &str| format!("{prefix}{model}");
            let listed: Vec<_> = session
                .models()
                .await
                .unwrap()
                .into_iter()
                .map(|model| {
                    (
                        model.id,
                        model.name,
                        model.is_default,
                        model.levels.join(" "),
                    )
                })
                .collect();
            assert_eq!(
                listed,
                [
                    (id("a"), "Model a".into(), true, "low medium".into()),
                    (id("b"), "Model b".into(), false, "medium high".into()),
                ]
            );
            for (model, level, answer, dropped) in [
                (None, None, r#"["a", "medium"]"#, false),
                (Some("b"), Some("high"), r#"["b", "high"]"#, false),
                (Some("b"), None, r#"["b", "medium"]"#, false),
                (None, Some("low"), r#"["a", "low"]"#, false),
                (Some("b"), Some("low"), r#"["a", "medium"]"#, true),
                (Some("b"), Some("high"), r#"["b", "high"]"#, false),
                (Some("gone"), None, r#"["a", "medium"]"#, true),
            ] {
                let choice = ModelChoice {
                    model: model.map(id),
                    level: level.map(str::to_owned),
                };
                session
                    .send_turn(PromptTurn::text("hello").with_choice(choice.clone()))
                    .unwrap();
                let (mut text, mut unavailable) = (String::new(), false);
                loop {
                    let event = tokio::time::timeout(Duration::from_secs(10), events.recv());
                    match event.await.unwrap().unwrap() {
                        SessionEvent::TextDelta { text: delta } => text.push_str(&delta),
                        SessionEvent::ChoiceUnavailable => unavailable = true,
                        SessionEvent::TurnDone { .. } => break,
                        SessionEvent::Ready { .. } => {}
                        other => panic!("unexpected {other:?}"),
                    }
                }
                assert_eq!(
                    (text.as_str(), unavailable),
                    (answer, dropped),
                    "{choice:?}"
                );
            }
            session.close().await;
        }
    }

    #[test]
    fn a_choice_counts_only_while_the_harness_offers_it() {
        let models =
            [("a", true, vec!["low"]), ("b", false, vec![])].map(|(id, is_default, levels)| {
                ModelInfo {
                    id: id.into(),
                    name: id.into(),
                    is_default,
                    levels: levels.into_iter().map(str::to_owned).collect(),
                }
            });
        let offered = |model: Option<&str>, level: Option<&str>, models: &[ModelInfo]| {
            ModelChoice {
                model: model.map(str::to_owned),
                level: level.map(str::to_owned),
            }
            .is_offered(models)
        };
        assert!(offered(None, None, &[]));
        assert!(offered(None, Some("low"), &models));
        assert!(offered(Some("b"), None, &models));
        assert!(!offered(Some("b"), Some("low"), &models));
        assert!(!offered(None, Some("max"), &models));
        assert!(!offered(Some("gone"), None, &models));
        assert!(!offered(None, Some("low"), &[]));
    }
}
