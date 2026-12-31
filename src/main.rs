//! A minimal glTF/GLB and OpenUSD viewer: `viewer <path/to/model>`.

use std::{
    path::PathBuf,
    process::ExitCode,
    sync::mpsc,
    time::Duration,
};

use notify::{EventKind, RecursiveMode, Watcher};
use ui::Widget;

use viewer::{
    ViewerState, ViewerWidget,
    cli,
    model::{self, LoadOptions},
    render,
    renderer::VulkanRenderer,
};

fn run_worker() -> ExitCode {
    use std::io::{BufRead, Write};

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut renderer: Option<viewer::render::HeadlessRenderer> = None;
    let mut last_model_path: Option<PathBuf> = None;

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                eprintln!("worker stdin error: {err}");
                return ExitCode::from(1);
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = (|| -> Result<usize, Box<dyn std::error::Error>> {
            let value: serde_json::Value = serde_json::from_str(trimmed)?;
            if value.get("quit").and_then(|v| v.as_bool()) == Some(true) {
                return Ok(usize::MAX);
            }
            let batches = value
                .get("batches")
                .and_then(|v| v.as_array())
                .ok_or("worker request missing 'batches' array")?;
            let mut count = 0usize;
            for batch in batches {
                let args = batch
                    .as_array()
                    .ok_or("each entry in 'batches' must be an array of strings")?;
                let os_args: Vec<std::ffi::OsString> = args
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .map(std::ffi::OsString::from)
                            .ok_or("batch argument must be a string")
                    })
                    .collect::<Result<_, _>>()?;
                let options = cli::parse(os_args)?;
                let model_path = PathBuf::from(&options.model.dir).join(&options.model.file);
                let load_options = LoadOptions::from(&options);
                if let Some(ref mut hr) = renderer {
                    if last_model_path.as_ref() != Some(&model_path) {
                        hr.reload(&model_path, &load_options)?;
                        last_model_path = Some(model_path.clone());
                    }
                } else {
                    renderer = Some(viewer::render::HeadlessRenderer::load(
                        &model_path,
                        &load_options,
                    )?);
                    last_model_path = Some(model_path.clone());
                }
                if let Some(ref mut hr) = renderer {
                    viewer::render::run_headless_on(hr, &options)?;
                }
                count += 1;
            }
            Ok(count)
        })();
        match resp {
            Ok(usize::MAX) => {
                let _ = writeln!(out, r#"{{"ok":true,"quit":true}}"#);
                let _ = out.flush();
                return ExitCode::SUCCESS;
            }
            Ok(count) => {
                let _ = writeln!(out, r#"{{"ok":true,"batches":{count}}}"#);
                let _ = out.flush();
            }
            Err(err) => {
                let msg = serde_json::json!({ "ok": false, "error": err.to_string() });
                let _ = writeln!(out, "{msg}");
                let _ = out.flush();
            }
        }
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--worker")) {
        return run_worker();
    }
    let options = match cli::parse(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            match &err {
                cli::CliError::Clap(clap_err) => {
                    let _ = clap_err.print();
                }
                _ => eprintln!("{err}"),
            }
            return ExitCode::from(err.exit_code());
        }
    };

    let save_render = !options.outputs.is_empty()
        || options.list_parts
        || options.list_zones
        || options.list_joints
        || options.list;
    if save_render {
        if let Err(err) = render::run_headless(&options) {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }

    let model_path = PathBuf::from(&options.model.dir).join(&options.model.file);
    let title = format!("viewer - {}", options.model.file);
    let trigger = match ui::new_trigger() {
        Ok(fd) => fd,
        Err(err) => {
            eprintln!("failed to create event trigger: {err}");
            return ExitCode::from(1);
        }
    };
    let trigger_clone = trigger
        .try_clone()
        .expect("clone eventfd trigger for file watcher");

    let (tx, rx) = mpsc::channel();
    let watch_path = model_path.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && matches!(ev.kind, EventKind::Modify(_) | EventKind::Create(_))
        {
            let _ = tx.send(());
            let _ = ui::trigger(&trigger_clone);
        }
    })
    .ok();
    if let Some(w) = watcher.as_mut() {
        let _ = w.watch(&watch_path, RecursiveMode::NonRecursive);
    }

    let res = ui::run_with_trigger(
        trigger,
        &title,
        Box::new(move |context, commands| {
            let load_options = LoadOptions::from(&options);
            let loaded = model::load_model(&model_path, &load_options)
                .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
            let state = ViewerState::new(
                options,
                loaded.bounds,
                loaded.selected_parts.clone(),
            );
            let renderer = VulkanRenderer::new(context, commands, loaded)?;
            let _ = Duration::from_millis(0);
            Ok(Box::new(ViewerWidget::new(renderer, state, model_path, rx, watcher)))
        }),
    );

    if let Err(err) = res {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
