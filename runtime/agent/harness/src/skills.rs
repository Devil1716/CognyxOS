use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub capabilities: Vec<String>,
}

#[derive(Default, Clone)]
pub struct SkillRegistry {
    skills: Arc<DashMap<String, Skill>>,
}

impl SkillRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, skill: Skill) {
        self.skills.insert(skill.id.clone(), skill);
    }

    pub fn get(&self, id: &str) -> Option<Skill> {
        self.skills.get(id).map(|e| e.value().clone())
    }

    pub fn list(&self) -> Vec<Skill> {
        self.skills.iter().map(|e| e.value().clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_list() {
        let reg = SkillRegistry::new();
        reg.register(Skill {
            id: "type-text".into(),
            name: "Type Text".into(),
            description: "Type into focused window".into(),
            capabilities: vec!["keyboard.type".into()],
        });
        assert_eq!(reg.list().len(), 1);
    }
}
