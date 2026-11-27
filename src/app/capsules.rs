use super::*;
use crate::core::{capsules, diagnostics};

#[derive(Default)]
pub(super) struct CapsuleUi {
    job: Option<Job<Outcome>>,
    for_name: String,
    loaded: bool,
    items: Vec<capsules::Capsule>,
    label: String,
    worlds: bool,
    automatic: bool,
    lines: Vec<String>,
    confirm: Option<String>,
    limits: capsules::StorageLimits,
    usage: Option<capsules::StorageUsage>,
    cleanup: Option<Vec<String>>,
    diagnostic_step: Option<usize>,
}
struct Outcome { name: String, items: Vec<capsules::Capsule>, lines: Vec<String>, restored: Option<Instance>, usage: Option<capsules::StorageUsage>, limits: capsules::StorageLimits }
impl CapsuleUi {
    pub(super) fn busy(&self) -> bool { self.job.is_some() }
    pub(super) fn automatic(&self) -> bool { self.automatic }
}
impl LimeApp {
    pub(super) fn poll_capsules(&mut self) {
        let Some(result) = self.capsules.job.as_ref().and_then(drain) else { return; };
        self.capsules.job = None;
        match result {
            Err(e) => { self.capsules.lines = vec![e.clone()]; self.toast = Some(e); }
            Ok(out) => {
                if let Some(inst) = out.restored {
                    self.upsert_instance(inst); self.save_state(); self.inst_edit_for = None; self.installed_for = None;
                }
                if self.capsules.for_name == out.name {
                    self.capsules.items = out.items; self.capsules.lines = out.lines;
                    self.capsules.usage = out.usage; self.capsules.limits = out.limits;
                    self.capsules.cleanup = None;
                }
            }
        }
    }
    fn capsule_action(&mut self, inst: &Instance, action: u8, id: String) {
        if self.capsules.job.is_some() { return; }
        if action != 4 { self.capsules.diagnostic_step = None; }
        let root = self.root.clone(); let inst = inst.clone();
        let label = self.capsules.label.clone(); let worlds = self.capsules.worlds;
        let limits = self.capsules.limits.clone();
        let cleanup = self.capsules.cleanup.clone().unwrap_or_default();
        self.capsules.job = Some(start_detached(&install::make_client(), move |_| {
            let mut restored = None;
            let lines = match action {
                1 => { capsules::create(&root,&inst,&label,worlds)?; vec!["Капсула сохранена локально.".into()] }
                2 => { let lines=capsules::compare(&root,&inst,&id)?; if lines.is_empty() {vec!["Изменений нет.".into()]} else {lines} }
                3 => { restored=Some(capsules::restore(&root,&inst,&id)?); vec!["Восстановлено. Состояние до отката сохранено отдельной капсулой.".into()] }
                4 => diagnostics::inspect(&root,&inst)?,
                5 => { capsules::save_storage_limits(&root,&inst.name,&limits)?; vec!["Лимиты сохранены. Автоматическое удаление отключено.".into()] }
                6 => { capsules::delete_capsules(&root,&inst.name,&cleanup)?; vec!["Выбранные старые капсулы удалены. Игровые файлы не изменены.".into()] }
                _ => Vec::new(),
            };
            let mut lines = lines;
            let items = match capsules::list(&root,&inst.name) {
                Ok(items) => items,
                Err(e) => { lines.push(format!("Не удалось обновить список: {e}")); Vec::new() }
            };
            let usage = match capsules::storage_usage(&root,&inst.name) {
                Ok(usage) => Some(usage),
                Err(e) => { lines.push(format!("Размер данных не вычислен: {e}")); None }
            };
            let limits = capsules::storage_limits(&root,&inst.name)?;
            Ok(Outcome {name:inst.name.clone(),items,lines,restored,usage,limits})
        }));
    }
    pub(super) fn draw_capsules(&mut self, ui: &mut egui::Ui, inst: &Instance) {
        if self.capsules.for_name != inst.name {
            self.capsules.for_name=inst.name.clone(); self.capsules.loaded=false;
            self.capsules.items.clear(); self.capsules.lines.clear(); self.capsules.confirm=None;
            self.capsules.usage=None; self.capsules.cleanup=None; self.capsules.diagnostic_step=None;
        }
        if !self.capsules.loaded && self.capsules.job.is_none() { self.capsules.loaded=true; self.capsule_action(inst,0,String::new()); }
        ui.heading("Капсулы и диагностика");
        ui.label("Локальная копия модов, конфигов, ресурспаков, шейдеров, versions и options. Библиотеки, Java и assets не копируются. Капсулы не отправляются в сеть.");
        ui.checkbox(&mut self.capsules.automatic,"Создавать капсулу перед запуском (до закрытия лаунчера)");
        ui.checkbox(&mut self.capsules.worlds,"Включить миры в ручную капсулу (может занять много места)");
        ui.add(egui::TextEdit::singleline(&mut self.capsules.label).hint_text("Название: например, рабочая сборка"));
        let idle = !self.is_busy() && !launch::is_running(&inst.name);
        ui.horizontal(|ui| {
            if ui.add_enabled(idle,egui::Button::new("Создать капсулу")).clicked() { self.capsule_action(inst,1,String::new()); }
            if ui.add_enabled(idle,egui::Button::new("Мастер диагностики")).clicked() { self.capsules.diagnostic_step=Some(0); self.capsule_action(inst,4,String::new()); }
            if ui.add_enabled(!self.is_busy(),egui::Button::new("Обновить список")).clicked() { self.capsule_action(inst,0,String::new()); }
        });
        if self.capsules.job.is_some() { ui.spinner(); ui.label("Работа с файлами… Не закрывайте лаунчер."); }
        if !idle { ui.label("Создание и восстановление доступны после остановки игры и завершения фоновых операций."); }
        ui.separator();
        ui.collapsing("Место на диске и безопасная очистка", |ui| {
            if let Some(usage)=&self.capsules.usage {
                ui.label(format!("Сборка целиком: {:.1} МиБ; капсулы: {:.1} МиБ ({} шт.). Размеры логические, не свободное место диска.",usage.instance_bytes as f64/1048576.0,usage.capsule_bytes as f64/1048576.0,usage.capsule_count));
                if (self.capsules.limits.max_capsules>0 && usage.capsule_count>self.capsules.limits.max_capsules)
                    || (self.capsules.limits.max_mib>0 && usage.capsule_bytes>self.capsules.limits.max_mib.saturating_mul(1048576)) {
                    ui.colored_label(egui::Color32::YELLOW,"Превышен лимит капсул. Ничего не удалено автоматически.");
                }
            }
            ui.add_enabled_ui(idle, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Лимит количества (0 — без лимита):");
                    if ui.add(egui::DragValue::new(&mut self.capsules.limits.max_capsules).range(0..=100000)).changed() { self.capsules.cleanup=None; }
                });
                ui.horizontal(|ui| {
                    ui.label("Лимит МиБ (0 — без лимита):");
                    if ui.add(egui::DragValue::new(&mut self.capsules.limits.max_mib).range(0..=10000000)).changed() { self.capsules.cleanup=None; }
                });
                if ui.button("Сохранить лимиты").clicked() { self.capsule_action(inst,5,String::new()); }
                if ui.button("Предпросмотр очистки по лимитам").clicked() {
                    self.capsules.cleanup=Some(capsules::cleanup_candidates(&self.capsules.items,&self.capsules.limits));
                }
                if let Some(ids)=self.capsules.cleanup.clone() {
                    let bytes=self.capsules.items.iter().filter(|c|ids.contains(&c.id)).flat_map(|c|&c.files).fold(0u64,|sum,f|sum.saturating_add(f.size));
                    ui.label(format!("Будут безвозвратно удалены {} капсул (~{:.1} МиБ содержимого). Последняя капсула сохраняется, лимит может остаться превышенным.",ids.len(),bytes as f64/1048576.0));
                    for c in self.capsules.items.iter().filter(|c|ids.contains(&c.id)) { ui.label(format!("{} · {} · {}",c.id,c.label,ago(c.created))); }
                    if ui.add_enabled(!ids.is_empty(),egui::Button::new("Подтверждаю удаление перечисленных капсул")).clicked() { self.capsule_action(inst,6,String::new()); }
                    if ui.button("Отменить очистку").clicked() { self.capsules.cleanup=None; }
                }
            });
        });
        for c in self.capsules.items.clone() {
            ui.push_id(&c.id,|ui| {
                ui.horizontal_wrapped(|ui| {
                    let bytes:u64=c.files.iter().map(|f|f.size).sum();
                    ui.label(format!("{} · {} · {} файлов · {:.1} МиБ{}", if c.label.is_empty() {"Без названия"} else {&c.label},ago(c.created),c.files.len(),bytes as f64 / 1048576.0,if c.include_saves {" · с мирами"} else {""}));
                    if ui.add_enabled(idle,egui::Button::new("Сравнить")).clicked() { self.capsule_action(inst,2,c.id.clone()); }
                    if ui.add_enabled(idle,egui::Button::new("Восстановить…")).clicked() { self.capsules.confirm=Some(c.id.clone()); }
                });
                if self.capsules.confirm.as_deref()==Some(&c.id) {
                    ui.colored_label(theme::green(),"Будут заменены файлы и настройки в области капсулы, включая удаление добавленных позже модов. Перед этим создаётся страховочная капсула. Миры меняются только если они включены в выбранную капсулу.");
                    ui.horizontal(|ui| {
                        if ui.add_enabled(idle,egui::Button::new("Подтверждаю восстановление")).clicked() { self.capsules.confirm=None; self.capsule_action(inst,3,c.id.clone()); }
                        if ui.button("Отмена").clicked() { self.capsules.confirm=None; }
                    });
                }
            });
        }
        ui.separator();
        if let Some(step)=self.capsules.diagnostic_step {
            if !self.capsules.busy() {
                let guides=diagnostics::guidance(&self.capsules.lines.join("\n"));
                let steps:Vec<_>=guides.iter().flat_map(|g|g.steps.iter().map(move |s|(g.title,*s))).collect();
                let index=step.min(steps.len()-1);
                ui.heading(format!("Шаг {}/{} · {}",index+1,steps.len(),steps[index].0));
                ui.label(steps[index].1);
                ui.label("Мастер ничего не меняет автоматически. Рекомендации не устанавливают виновность мода.");
                ui.horizontal(|ui| {
                    if ui.add_enabled(index>0,egui::Button::new("Назад")).clicked() { self.capsules.diagnostic_step=Some(index-1); }
                    if ui.add_enabled(index+1<steps.len(),egui::Button::new("Далее")).clicked() { self.capsules.diagnostic_step=Some(index+1); }
                    if ui.button("Закрыть мастер").clicked() { self.capsules.diagnostic_step=None; }
                });
            }
        }
        for line in &self.capsules.lines { ui.label(line); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capsule_page_renders_without_network_or_window() {
        let root=std::env::temp_dir().join(format!("lime-capsule-ui-{}",std::process::id()));
        let ctx=egui::Context::default();
        let mut app=LimeApp::with_root(&ctx,root.clone(),None);
        let inst=Instance{name:"capsule ui".into(),..Default::default()};
        app.capsules.for_name=inst.name.clone(); app.capsules.loaded=true;
        let mut out=ctx.run_ui(egui::RawInput::default(),|ui| {
            egui::CentralPanel::default().show(ui,|ui|app.draw_capsules(ui,&inst));
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty()); assert!(!app.capsules.busy());
        if root.exists() {std::fs::remove_dir_all(root).unwrap();}
    }
}
