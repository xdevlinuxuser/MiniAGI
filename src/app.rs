use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crate::config::Config;
use crate::goals::GoalsStore;
use crate::lessons::LessonStore;
use crate::llm::Provider;
use crate::memory::MemoryStore;
use crate::permissions::PermissionManager;
use crate::plan::PlanStore;
use crate::secrets::Secrets;
use crate::session::SessionStore;
use crate::skills::SkillStore;
use crate::tools::ToolRegistry;
use crate::world::WorldModel;

pub struct App {
    pub home: PathBuf,
    pub cwd: Mutex<PathBuf>,
    pub config: Config,
    pub secrets: Secrets,
    pub memory: Arc<MemoryStore>,
    pub skills: Arc<SkillStore>,
    pub goals: Arc<GoalsStore>,
    pub permissions: Arc<PermissionManager>,
    pub provider: RwLock<Arc<dyn Provider>>,
    pub tools: ToolRegistry,
    pub sessions: SessionStore,
    pub world: Arc<WorldModel>,
    pub plans: Arc<PlanStore>,
    pub lessons: Arc<LessonStore>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        home: PathBuf,
        cwd: PathBuf,
        config: Config,
        secrets: Secrets,
        memory: Arc<MemoryStore>,
        skills: Arc<SkillStore>,
        goals: Arc<GoalsStore>,
        permissions: Arc<PermissionManager>,
        provider: Arc<dyn Provider>,
        tools: ToolRegistry,
        sessions: SessionStore,
    ) -> Self {
        let world = Arc::new(WorldModel::new(&home));
        let plans = Arc::new(PlanStore::new(&home));
        let lessons = Arc::new(LessonStore::new(&home));
        Self {
            home,
            cwd: Mutex::new(cwd),
            config,
            secrets,
            memory,
            skills,
            goals,
            permissions,
            provider: RwLock::new(provider),
            tools,
            sessions,
            world,
            plans,
            lessons,
        }
    }

    pub fn cwd(&self) -> PathBuf {
        self.cwd.lock().unwrap().clone()
    }

    pub fn set_cwd(&self, path: &Path) {
        *self.cwd.lock().unwrap() = path.to_path_buf();
    }

    pub fn provider_arc(&self) -> Arc<dyn Provider> {
        self.provider.read().unwrap().clone()
    }

    pub fn set_provider(&self, provider: Arc<dyn Provider>) {
        *self.provider.write().unwrap() = provider;
    }

    pub fn provider_name(&self) -> String {
        self.provider.read().unwrap().name().to_string()
    }

    pub fn provider_label(&self) -> String {
        self.provider_arc().label()
    }

    pub fn model(&self) -> String {
        self.provider_arc().model().to_string()
    }

    pub fn permission_mode(&self) -> String {
        self.permissions.mode()
    }
}
