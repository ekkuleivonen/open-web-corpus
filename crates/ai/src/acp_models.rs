use agent_client_protocol::Agent;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOption, SessionConfigSelectOptions, SessionId,
    SetSessionConfigOptionRequest,
};

use crate::models::{ModelChoice, ModelInfo};

const MODEL: SessionConfigOptionCategory = SessionConfigOptionCategory::Model;
const LEVEL: SessionConfigOptionCategory = SessionConfigOptionCategory::ThoughtLevel;

struct Setting {
    id: SessionConfigId,
    current: String,
    values: Vec<(String, String)>,
}

pub(crate) struct AcpModels {
    connection: ConnectionTo<Agent>,
    session_id: SessionId,
    options: Vec<SessionConfigOption>,
    start: ModelChoice,
    applied: ModelChoice,
}

impl AcpModels {
    pub(crate) fn new(
        connection: ConnectionTo<Agent>,
        session_id: SessionId,
        options: Vec<SessionConfigOption>,
    ) -> Self {
        let mut models = Self {
            connection,
            session_id,
            options,
            start: ModelChoice::default(),
            applied: ModelChoice::default(),
        };
        models.start = ModelChoice {
            model: models.setting(&MODEL).map(|setting| setting.current),
            level: models.setting(&LEVEL).map(|setting| setting.current),
        };
        models
    }

    fn setting(&self, category: &SessionConfigOptionCategory) -> Option<Setting> {
        let named =
            |option: &SessionConfigSelectOption| (option.value.0.to_string(), option.name.clone());
        self.options.iter().find_map(|option| {
            if option.category.as_ref() != Some(category) {
                return None;
            }
            let SessionConfigKind::Select(select) = &option.kind else {
                return None;
            };
            let values = match &select.options {
                SessionConfigSelectOptions::Ungrouped(options) => {
                    options.iter().map(named).collect()
                }
                SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| group.options.iter().map(named))
                    .collect(),
                _ => return None,
            };
            Some(Setting {
                id: option.id.clone(),
                current: select.current_value.0.to_string(),
                values,
            })
        })
    }

    async fn set(&mut self, category: &SessionConfigOptionCategory, value: &str) -> bool {
        let Some(setting) = self.setting(category) else {
            return false;
        };
        if !setting.values.iter().any(|(id, _)| id == value) {
            return false;
        }
        if setting.current == value {
            return true;
        }
        let request =
            SetSessionConfigOptionRequest::new(self.session_id.clone(), setting.id, value);
        match self.connection.send_request(request).block_task().await {
            Ok(response) => {
                self.options = response.config_options;
                true
            }
            Err(_) => false,
        }
    }

    async fn switch(&mut self, choice: &ModelChoice) -> bool {
        if let Some(model) = choice.model.clone().or_else(|| self.start.model.clone())
            && !self.set(&MODEL, &model).await
        {
            return false;
        }
        if let Some(level) = &choice.level {
            return self.set(&LEVEL, level).await;
        }
        if let Some(level) = self.start.level.clone() {
            self.set(&LEVEL, &level).await;
        }
        true
    }

    pub(crate) async fn apply(&mut self, choice: ModelChoice) -> bool {
        if choice == self.applied {
            return true;
        }
        let switched = self.switch(&choice).await;
        self.applied = if switched {
            choice
        } else {
            self.switch(&ModelChoice::default()).await;
            ModelChoice::default()
        };
        switched
    }

    pub(crate) async fn list(&mut self) -> Vec<ModelInfo> {
        let values = self
            .setting(&MODEL)
            .map(|setting| setting.values)
            .unwrap_or_default();
        let mut models = Vec::new();
        for (id, name) in values {
            if !self.set(&MODEL, &id).await {
                continue;
            }
            models.push(ModelInfo {
                is_default: self.start.model.as_ref() == Some(&id),
                id,
                name,
                levels: self
                    .setting(&LEVEL)
                    .map(|setting| setting.values.into_iter().map(|(id, _)| id).collect())
                    .unwrap_or_default(),
            });
        }
        let applied = self.applied.clone();
        self.switch(&applied).await;
        models
    }
}
