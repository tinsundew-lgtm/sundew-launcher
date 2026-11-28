//! Reviewed Modrinth updates: planning is read-only; commit always creates a capsule.
use super::*;

#[derive(Default)]
pub(super) struct ModUpdatesUi {
    plan_job: Option<Job<mods::UpdatePlan>>,
    pub(super) preview: Option<mods::UpdatePlan>,
    target: Option<(Instance, mods::ContentKind)>,
    pub(super) message: Option<String>,
}

impl ModUpdatesUi {
    pub(super) fn busy(&self) -> bool { self.plan_job.is_some() }
}

impl LimeApp {
    pub(super) fn check_updates(&mut self, inst: &Instance) {
        if self.is_busy() || launch::is_running(&inst.name) { return; }
        self.mod_updates.preview = None;
        self.mod_updates.message = None;
        self.mod_updates.target = Some((inst.clone(), self.content_kind));
        self.updates.clear();
        let items = self.installed_items.clone();
        let inst = inst.clone();
        let kind = self.content_kind;
        self.updates_job = Some(start_detached(&install::make_client(), move |c| mods::check_updates(c, &items, &inst, kind)));
    }

    /// Prepare a review, never mutate the live instance on a version button click.
    pub(super) fn apply_updates(&mut self, inst: &Instance, only: Option<&str>) {
        if self.is_busy() || launch::is_running(&inst.name) { return; }
        let pairs: Vec<_> = self.updates.iter()
            .filter(|u| only.is_none_or(|name| name == u.file_name))
            .filter_map(|u| self.installed_items.iter().find(|i| i.file_name == u.file_name)
                .map(|i| (i.clone(), u.new_version.clone())))
            .collect();
        if pairs.is_empty() { return; }
        let (root, inst, kind) = (self.root.clone(), inst.clone(), self.content_kind);
        self.mod_updates.target = Some((inst.clone(), kind));
        self.mod_updates.message = None;
        self.mod_updates.preview = None;
        self.mod_updates.plan_job = Some(start_detached(&install::make_client(), move |c| {
            mods::plan_updates(c, &root, &inst, kind, &pairs)
        }));
    }

    pub(super) fn poll_mod_updates(&mut self) {
        if let Some(result) = self.mod_updates.plan_job.as_ref().and_then(drain) {
            self.mod_updates.plan_job = None;
            match result {
                Ok(plan) => self.mod_updates.preview = Some(plan),
                Err(e) => {
                    self.mod_updates.message = Some(format!("Обновление не начато: {e}"));
                    self.toast = self.mod_updates.message.clone();
                }
            }
        }
    }

    fn confirm_mod_updates(&mut self, inst: &Instance) {
        if self.is_busy() || launch::is_running(&inst.name) { return; }
        let Some((target, kind)) = &self.mod_updates.target else { return; };
        if target.name != inst.name || target.game_version != inst.game_version
            || target.loader != inst.loader || *kind != self.content_kind {
            self.mod_updates.preview = None;
            self.mod_updates.message = Some("Сборка изменилась. Повторите проверку.".into());
            return;
        }
        let Some(plan) = self.mod_updates.preview.take() else { return; };
        let (root, inst) = (self.root.clone(), inst.clone());
        let prog = Arc::new(install::InstallProgress::new());
        let progress = prog.clone();
        self.update_job = Some(start_detached(&install::make_client(), move |c| {
            mods::execute_updates(c, &root, &inst, &plan, Some(&progress))
        }));
        self.mod_install_prog = Some(prog);
        self.mod_updates.message = None;
    }

    pub(super) fn draw_mod_update_review(&mut self, ui: &mut egui::Ui, inst: &Instance) {
        if self.mod_updates.target.as_ref().is_some_and(|(target, kind)| target.name != inst.name || *kind != self.content_kind) {
            self.mod_updates.preview = None;
        }
        if let Some(msg) = &self.mod_updates.message { ui.label(msg); }
        if self.mod_updates.busy() { ui.spinner(); ui.label("Проверка версий и полного графа зависимостей Modrinth…"); }
        let Some(plan) = self.mod_updates.preview.clone() else { return; };
        ui::card().show(ui, |ui| {
            ui.heading("Просмотр изменений перед обновлением");
            ui.label(format!("{} · Minecraft {} · {}", inst.name, inst.game_version, loader_label(inst)));
            ui.label("Перед любым изменением файлов обязательна капсула. Если создать её нельзя — обновление не начнётся. Сначала скачиваются и проверяются все файлы. Откат — только вручную через существующие капсулы.");
            egui::ScrollArea::vertical().id_salt("mod-update-review").max_height(340.0).show(ui, |ui| {
                for change in &plan.changes {
                    ui.separator();
                    let old = change.old.as_ref().and_then(|i| i.version_number.as_deref()).unwrap_or(if change.old.is_some() { "установленная версия" } else { "новая обязательная зависимость" });
                    ui.label(RichText::new(format!("{}: {} → {}{}", change.version.name, old, change.version.version_number,
                        if change.enabled { "" } else { " (останется выключенным)" })).strong());
                    if let Some(item) = &change.old { ui.label(format!("Заменить: {}", item.file_name)); }
                    if let Some(file) = change.version.primary_file() { ui.label(format!("Новый файл: {} · {}", file.filename, format_size(file.size))); }
                    ui.label(format!("Заявлено автором: Minecraft {} · {}", change.version.game_versions.join(", "), change.version.loaders.join(", ")));
                    ui.collapsing("Изменения автора (Modrinth)", |ui| {
                        ui.label(change.version.changelog.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("Автор не предоставил список изменений."));
                    });
                }
                for note in &plan.notes { ui.label(note); }
            });
            ui.horizontal(|ui| {
                let idle = !self.is_busy() && !launch::is_running(&inst.name);
                if ui.add_enabled(idle, egui::Button::new("Создать капсулу и обновить")).clicked() { self.confirm_mod_updates(inst); }
                if ui.button("Отмена").clicked() { self.mod_updates.preview = None; }
            });
            ui.label("Ручной откат: откройте сборку → Капсулы → Обновить список → выберите «Перед обновлением Modrinth» → Восстановить.");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_actions_are_blocked_during_other_operations() {
        let root = PathBuf::from("target").join(format!("mod-update-ui-{}", std::process::id()));
        let ctx = egui::Context::default();
        let mut app = LimeApp::with_root(&ctx, root.clone(), None);
        let inst = Instance { name: "updates".into(), game_version: "1.21".into(), loader: "fabric".into(), ..Default::default() };
        app.update_job = Some(Arc::new(Mutex::new(None)));
        app.check_updates(&inst);
        app.apply_updates(&inst, None);
        assert!(app.updates_job.is_none());
        assert!(app.mod_updates.plan_job.is_none());
        assert!(app.is_busy());
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.draw_mod_update_review(ui, &inst));
        });
        out.textures_delta.clear();
        if root.exists() { std::fs::remove_dir_all(root).unwrap(); }
    }
}
