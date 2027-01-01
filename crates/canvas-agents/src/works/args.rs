//! The only place that makes a worker's command line.
//!
//! An argument, a working folder and a variable come only from (1) the
//! approved text of `factory.yaml`, (2) a value that equals an entry of an
//! approved list, (3) a path or an id that the Keeper made, (4) a
//! conversation id in the form of the agent program. Titles, texts and reasons
//! go into `prompt.md` and `task.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use canvas_common::protocol::AgentLaunch;
use canvas_model::agent::AgentKind;
use canvas_model::works::keeper::queue::WorkItem;
use canvas_model::works::keeper::spec::{AgentMore, EngineFile, Program, PromptBy};
use canvas_model::works::keeper::state::Role;
use canvas_model::works::keeper::talk::StepSettings;
use canvas_model::works::keeper::{LOOP_LIMIT_MS, file};
use canvas_model::works::{AgentSpec, ENV_LOOP, ENV_ROUND, ENV_STEP, ENV_WORKS};

use super::spawn::{self, RunSpec};
use crate::agents::{self, Integration, Provide};

/// The folder of the run, for a worker and `atelier factory helper`.
pub const ENV_RUN_DIR: &str = "ATELIER_RUN_DIR";

/// What the service can have from a session that it was started in: names, not
/// beginnings, because settings such as `CLAUDE_CONFIG_DIR` must stay.
pub const REMOVED: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "COPILOT_AGENT_SESSION_ID",
    "COPILOT_CLI",
    "OPENCODE",
    "OPENCODE_PID",
    "OPENCODE_SERVER_PASSWORD",
    "OPENCODE_SERVER_USERNAME",
    "ATELIER_AGENT",
    "ATELIER_HOP",
    "ATELIER_LOOP",
    "ATELIER_PASSIVE",
    "ATELIER_ROUND",
    "ATELIER_RUN_DIR",
    "ATELIER_SESSION",
    "ATELIER_SESSION_AGENT",
    "ATELIER_STEP",
    "ATELIER_TARGET",
    "ATELIER_TARGET_HEAD",
    "ATELIER_WORKS",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TMUX",
    "TMUX_PANE",
    "WT_PROFILE_ID",
    "WT_SESSION",
];

/// Nobody answers a question of a worker.
const QUIET: [(&str, &str); 4] = [("CI", "1"), ("GIT_TERMINAL_PROMPT", "0"), ("GCM_INTERACTIVE", "never"), ("NO_COLOR", "1")];

/// A conversation that goes on.
#[derive(Clone, Copy, Debug)]
pub struct Resume<'a> {
    pub conversation: &'a str,
    /// The folder of the run that began it: an agent program finds a
    /// conversation only from the same working folder.
    pub run: &'a Path,
}

/// Everything that a command line may depend on.
#[derive(Clone, Copy, Debug)]
pub struct RunCtx<'a> {
    pub home: &'a Path,
    /// `works::key`.
    pub key: &'a str,
    /// The folder of this run; its name is the run's id.
    pub dir: &'a Path,
    /// The group's folder.
    pub folder: &'a Path,
    /// The approved version of the file.
    pub file: &'a EngineFile,
    pub role: Role,
    /// An agent of the file (its name there), or else `program`.
    pub agent: Option<&'a str>,
    pub program: Option<&'a Program>,
    /// Of the step; each value is compared with the approved lists.
    pub settings: &'a StepSettings,
    pub stage: Option<&'a str>,
    pub loop_id: Option<&'a str>,
    pub item: Option<&'a WorkItem>,
    pub round: Option<&'a str>,
    pub resume: Option<Resume<'a>>,
    /// It may write its report, and no other file.
    pub read_only: bool,
}

/// What an agent program calls the things that `AgentLaunch` does not have
/// for a run without a window. From the programs' own help (December 2026):
/// `claude --help`, `opencode run --help`, and for Copilot
/// docs.github.com/en/copilot/reference/copilot-cli-reference.
fn more_args(kind: AgentKind, more: &AgentMore, effort: Option<&str>, dirs: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let mut args = Vec::new();
    let mut env = Vec::new();
    match kind {
        // `--disallowedTools <tools...>`: "Comma or space-separated list of tool names to deny".
        AgentKind::Claude if !more.denied.is_empty() => args.extend(["--disallowedTools".to_owned(), more.denied.iter().map(|rule| claude_rule(rule)).collect::<Vec<_>>().join(",")]),
        AgentKind::Claude => {}
        AgentKind::Copilot => {
            // `--deny-tool` knows kinds of permission (`shell(git push)`, `write`),
            // `--excluded-tools` names of tools. A name that only one of them knows is
            // denied by that one, and a denial wins over `--allow-all`.
            for tool in &more.denied {
                args.push(format!("--deny-tool={tool}"));
                if !tool.contains('(') {
                    args.push(format!("--excluded-tools={tool}"));
                }
            }
            // `AgentLaunch` gives these only to sessions with a window.
            if let Some(effort) = effort {
                args.extend(["--reasoning-effort".to_owned(), effort.to_owned()]);
            }
            for dir in dirs {
                args.extend(["--add-dir".to_owned(), dir.clone()]);
            }
        }
        AgentKind::OpenCode => {
            // `--auto`: "auto-approve permissions that are not explicitly denied".
            if !more.denied.is_empty() {
                let rules: serde_json::Map<String, serde_json::Value> = more.denied.iter().map(|tool| (tool.clone(), "deny".into())).collect();
                env.push(("OPENCODE_PERMISSION".to_owned(), serde_json::Value::Object(rules).to_string()));
            }
            // `--variant`: "model variant (provider-specific reasoning effort, …)".
            if let Some(effort) = effort {
                args.extend(["--variant".to_owned(), effort.to_owned()]);
            }
        }
    }
    (args, env)
}

/// `C:\x` or `C:/x` as Claude Code writes it in its rules: `/c/x`.
fn claude_path(path: &str) -> Option<String> {
    let (drive, rest) = path.split_once(':')?;
    let absolute = drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic()) && rest.starts_with(['/', '\\']);
    absolute.then(|| format!("/{}{}", drive.to_lowercase(), rest.replace('\\', "/")))
}

/// A rule about files with a path of Windows would deny nothing, and nobody
/// would hear of it.
fn claude_rule(rule: &str) -> String {
    let path = rule.split_once('(').filter(|(tool, _)| ["Read", "Edit"].contains(tool)).and_then(|(tool, path)| Some((tool, claude_path(path.trim_start_matches('/'))?)));
    path.map_or_else(|| rule.to_owned(), |(tool, path)| format!("{tool}(/{path}"))
}

/// What gives an agent program all rights ([`crate::agents`]).
const FREE: [&str; 3] = ["--dangerously-skip-permissions", "--allow-all", "--auto"];

/// Arguments, and variables of the environment (name, value).
type ArgsAndEnv = (Vec<String>, Vec<(String, String)>);

/// A run that reads the project and writes only `report`. From the programs'
/// own documentation (December 2026): code.claude.com/docs/en/permissions,
/// docs.github.com/en/copilot/reference (tool permission patterns),
/// opencode.ai/docs/permissions.
fn only_reads(kind: AgentKind, report: &Path) -> Result<ArgsAndEnv, String> {
    let path = text(report)?.replace('\\', "/");
    Ok(match kind {
        AgentKind::Claude => {
            // `//` begins an absolute path. The mode refuses what no rule
            // allows. No other server gives it more tools.
            let path = claude_path(&path).unwrap_or(path);
            let args = ["--permission-mode", "dontAsk", "--strict-mcp-config", "--tools", "Read,Grep,Glob,Write", "--disallowedTools", "Bash,PowerShell,NotebookEdit,Task,WebFetch", "--allowedTools"];
            (args.into_iter().map(str::to_owned).chain([format!("Read,Grep,Glob,Edit(/{path})")]).collect(), Vec::new())
        }
        AgentKind::Copilot => (vec!["--deny-tool=shell".into(), format!("--allow-tool=write({path})")], Vec::new()),
        AgentKind::OpenCode => {
            // The last rule that fits counts, so its order must stay.
            let path = serde_json::Value::from(path);
            let rules = format!(r#"{{"*":"deny","read":"allow","grep":"allow","glob":"allow","list":"allow","external_directory":"allow","edit":{{"*":"deny",{path}:"allow"}}}}"#);
            (Vec::new(), vec![("OPENCODE_PERMISSION".to_owned(), rules)])
        }
    })
}

/// The agent program that a name in the file means (`None`: any program).
fn kind_of(program: &str) -> Option<AgentKind> {
    agents::ALL.into_iter().find(|kind| kind.id() == program)
}

/// `run.json` of a run, or why it cannot start.
pub fn build(ctx: &RunCtx) -> Result<RunSpec, String> {
    build_for(ctx, false)
}

pub(super) fn build_for(ctx: &RunCtx, chat: bool) -> Result<RunSpec, String> {
    let id = ctx.dir.file_name().and_then(|name| name.to_str()).filter(|id| is_id(id)).ok_or("The run folder has no name.")?;
    let mut spec = RunSpec { id: id.to_owned(), item: ctx.item.map(|item| item.id.clone()), stage: ctx.stage.unwrap_or_default().to_owned(), role: ctx.role, never_stop: ctx.file.more.never_stop.clone(), ..RunSpec::default() };
    spec.env = ids(ctx, id);
    let stage = ctx.stage.and_then(|stage| ctx.file.more.stages.get(stage));
    let asked = ctx.settings.agent.as_deref();
    if let Some(stage) = stage.filter(|stage| ctx.loop_id.is_none() && !stage.commands.is_empty()) {
        // Whatever agent the step names: these are the approved programs.
        for command in &stage.commands {
            let (program, args) = program_run(ctx, &command.program)?;
            spec.commands.push([vec![program], args].concat());
        }
        spec.program = text(&std::env::current_exe().map_err(|e| format!("Atelier does not find itself: {e}"))?)?;
        spec.args = vec!["factory".into(), "commands".into()];
        spec.cwd = text(ctx.folder)?;
        spec.env.extend(variables(ctx, &BTreeMap::new())?);
        spec.limit_ms = ctx.stage.map_or(0, |stage| ctx.file.stage_limit_ms(stage));
    } else if ctx.program.is_none() || asked.is_some() {
        let name = asked.or(ctx.agent).ok_or("The run has no agent and no program.")?;
        let agent = ctx.file.base.agents.get(name).ok_or_else(|| format!("The agent {:?} is not in the file.", short(name)))?;
        if chat { spec.chat = agent.program.clone(); }
        agent_run(ctx, name, agent, &mut spec)?;
        spec.limit_ms = match (ctx.loop_id, ctx.stage) {
            (Some(id), _) => ctx.file.loop_limit_ms(id),
            (None, Some(stage)) => ctx.file.stage_limit_ms(stage),
            (None, None) => ctx.file.more.planner.limit_ms,
        };
    } else if let Some(program) = ctx.program {
        (spec.program, spec.args) = program_run(ctx, &program.program)?;
        spec.plain_loop = ctx.role == Role::Loop;
        spec.cwd = text(ctx.folder)?;
        spec.env.extend(variables(ctx, &BTreeMap::new())?);
        spec.limit_ms = match program.limit_ms {
            0 => ctx.loop_id.map_or(LOOP_LIMIT_MS, |id| ctx.file.loop_limit_ms(id)),
            limit => limit,
        };
    }
    if let Some(limit) = ctx.settings.limit_ms.filter(|limit| *limit > 0) {
        spec.limit_ms = limit;
    }
    if let Some(check) = stage.and_then(|stage| stage.check.as_ref()) {
        let (program, args) = program_run(ctx, &check.program)?;
        spec.check = Some(Program { program: [vec![program], args].concat(), limit_ms: check.limit_ms });
    }
    Ok(spec)
}

/// Removes the outer session and names this run.
fn ids(ctx: &RunCtx, id: &str) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = REMOVED.iter().flat_map(|name| canvas_common::env::both(name, "")).map(|(name, _)| (format!("-{name}"), String::new())).collect();
    let mut set = |name: &str, value: &str| env.extend(canvas_common::env::both(name, value));
    set("ATELIER_SESSION", id);
    set("ATELIER_HOME", &ctx.home.to_string_lossy());
    set(ENV_RUN_DIR, &ctx.dir.to_string_lossy());
    // Ids of the Keeper and the book; anything else is no id, and stays out.
    for (name, value) in [(ENV_WORKS, Some(ctx.key)), (ENV_STEP, ctx.item.map(|item| item.id.as_str())), (ENV_LOOP, ctx.loop_id), (ENV_ROUND, ctx.round)] {
        if let Some(value) = value.filter(|value| is_id(value)) {
            set(name, value);
        }
    }
    env
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.len() <= 80 && text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
}

/// Those of Atelier, then those of the file for each run, then the agent's:
/// each name one time, with its last value (Windows does not know its case).
/// `{run}` and `{folder}` in a value of the file are filled, as in arguments.
fn variables(ctx: &RunCtx, own: &BTreeMap<String, String>) -> Result<Vec<(String, String)>, String> {
    let all: Vec<(String, String)> = QUIET.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).chain(ctx.file.more.env.clone()).chain(own.clone()).collect();
    let (names, values): (Vec<_>, Vec<_>) = all.iter().enumerate().filter(|(n, (name, _))| !all[n + 1..].iter().any(|(later, _)| later.eq_ignore_ascii_case(name))).map(|(_, one)| one.clone()).unzip();
    let value = |(name, value): (String, String)| {
        // One kind of separator: a program can cut its folder at each of them.
        let value = if is_temp(&name) && Path::new(&value).is_absolute() { text(&Path::new(&value).components().collect::<PathBuf>())? } else { value };
        Ok((name, value))
    };
    names.into_iter().zip(filled(ctx.folder, ctx.dir, &values)?).map(value).collect()
}

/// The names that say where a program puts its temporary files.
pub(super) fn is_temp(name: &str) -> bool {
    ["TEMP", "TMP", "TMPDIR"].iter().any(|one| one.eq_ignore_ascii_case(name))
}

fn agent_run(ctx: &RunCtx, name: &str, agent: &AgentSpec, spec: &mut RunSpec) -> Result<(), String> {
    let none = AgentMore::default();
    let more = ctx.file.more.agents.get(name).unwrap_or(&none);
    let stage = ctx.stage.and_then(|stage| ctx.file.more.stages.get(stage));
    // A step's choice must be in a list; the file's own values are approved as they are.
    let chosen = |what: &str, asked: &Option<String>, list: &[String], own: Option<&String>, file: [Option<&String>; 2]| match asked {
        Some(asked) if list.contains(asked) || own == Some(asked) => Ok(Some(asked.clone())),
        Some(asked) => Err(format!("The {what} {:?} is not in the list of the agent {name}.", short(asked))),
        None => Ok(file.into_iter().flatten().find(|value| !value.is_empty()).cloned()),
    };
    let model = chosen("model", &ctx.settings.model, &more.models, Some(&agent.model).filter(|m| !m.is_empty()), [stage.and_then(|s| s.model.as_ref()), Some(&agent.model)])?;
    let effort = chosen("effort", &ctx.settings.effort, &more.efforts, more.effort.as_ref(), [stage.and_then(|s| s.effort.as_ref()), more.effort.as_ref()])?;
    let cwd = match (&ctx.settings.folder, ctx.resume) {
        _ if !spec.chat.is_empty() => ctx.folder.to_path_buf(),
        (_, Some(resume)) => first_folder(ctx, &resume)?,
        (Some(asked), None) if ctx.file.more.folders.contains(asked) => ctx.folder.join(asked),
        (Some(asked), None) => return Err(format!("The folder {:?} is not in the list of folders.", short(asked))),
        (None, None) => approved_folder(ctx, &agent.cwd)?,
    };
    if !cwd.is_dir() {
        return Err(format!("The working folder {} is not there.", cwd.display()));
    }
    let dirs = more.add_folders.iter().map(|dir| approved_folder(ctx, dir).and_then(|dir| text(&dir))).collect::<Result<Vec<_>, _>>()?;
    spec.cwd = text(&cwd)?;
    let kind = kind_of(&agent.program);
    if let Some(kind) = kind {
        known(ctx, kind, agent, more, model, effort, dirs, spec)?;
    } else if ctx.read_only {
        return Err(format!("{} is not an agent program that Atelier can start so that it only reads. Name claude, copilot or opencode as the Planner's program.", agent.program));
    } else {
        // Never a silent gap: what the program cannot be told is an error.
        for (what, set) in [("tools can be denied", !more.denied.is_empty()), ("an effort can be chosen", effort.is_some()), ("more folders can be given", !dirs.is_empty()), ("a conversation can go on", ctx.resume.is_some() && spec.chat.is_empty())] {
            if set {
                return Err(format!("{} is not an agent program for which {what}.", agent.program));
            }
        }
        let words: Vec<String> = [&agent.program].into_iter().chain(&agent.args).cloned().collect();
        (spec.program, spec.args) = program_run(ctx, &words)?;
        if !spec.chat.is_empty() {
            spec.conversation = Some(ctx.resume.map(|r| r.conversation.to_owned()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string()));
            spec.env.push(("ATELIER_CHAT_SESSION".into(), spec.conversation.clone().unwrap_or_default()));
        }
    }
    if more.prompt_by == PromptBy::Stdin {
        spec.stdin = Some(spawn::PROMPT.to_owned());
    }
    spec.priority = more.priority;
    spec.env.extend(variables(ctx, &more.env)?);
    spec.secrets = more.secrets.iter().map(|(variable, name)| (variable.clone(), name.clone())).collect();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn known(ctx: &RunCtx, kind: AgentKind, agent: &AgentSpec, more: &AgentMore, model: Option<String>, effort: Option<String>, dirs: Vec<String>, spec: &mut RunSpec) -> Result<(), String> {
    let provider = kind.provider();
    if let Some(taken) = agent.args.iter().find(|arg| provider.reserved_args().iter().any(|taken| arg == taken || arg.starts_with(&format!("{taken}=")))) {
        return Err(format!("The argument {taken} would choose another conversation."));
    }
    let resume = ctx.resume.map(|resume| resume.conversation);
    if resume.is_some_and(|id| !provider.is_session_id(id)) {
        return Err(format!("This is not an id of a conversation of {}.", kind.id()));
    }
    // OpenCode makes its own id.
    let conversation = resume.map(str::to_owned).or_else(|| (kind != AgentKind::OpenCode).then(|| uuid::Uuid::new_v4().to_string()));
    let run = text(ctx.dir)?;
    let (args, env) = more_args(kind, more, effort.as_deref(), &dirs);
    let launch = AgentLaunch {
        agent: kind.id().to_owned(),
        native_id: conversation.clone(),
        resume: resume.is_some(),
        model,
        effort,
        add_dirs: dirs,
        allow_all: !ctx.read_only,
        // The run folder: `prompt.md` and `report.json` are there.
        group_folder: Some(run.clone()),
        // Claude Code goes with a `cd` to the folder of the run, and then takes
        // that one for its working folder, which is deleted later.
        headless_prompt: Some(if spec.chat.is_empty() {
            format!("Read the file {} in the folder {run} and do what it says. Your working folder is {}: only the report belongs in the other one.", spawn::PROMPT, spec.cwd)
        } else {
            format!("Read the current factory chat turn in {run}/prompt.md. Answer it directly in text, without writing a report.")
        }),
        env,
        ..AgentLaunch::default()
    };
    let plugin = ctx.home.join("plugin");
    let integration = Integration { plugin_dir: plugin.is_dir().then_some(plugin), ..Integration::default() };
    let command = provider.command(&spec.id, &launch, &integration).map_err(|e| format!("{e:#}"))?;
    let mut words = command.args;
    if !spec.chat.is_empty() {
        match kind {
            AgentKind::Claude => words.extend(["--output-format", "stream-json", "--verbose", "--include-partial-messages"].map(String::from)),
            AgentKind::OpenCode => words.extend(["--format", "json"].map(String::from)),
            AgentKind::Copilot => words.push("--silent".into()),
        }
    }
    if more.prompt_by == PromptBy::Stdin {
        // All three read a prompt from standard input: Claude Code after `-p`,
        // Copilot without `-p`, OpenCode after `run`.
        let at = words.iter().position(|word| word == "-p" || word == "run").ok_or("The prompt has no place.")?;
        words.remove(at + 1);
        if kind == AgentKind::Copilot {
            words.remove(at);
        }
    }
    words.extend(args);
    if ctx.read_only {
        // A run without a window gets all rights, whatever `allow_all` says;
        // the last arguments of the file could give them too.
        words.retain(|word| !FREE.contains(&word.as_str()));
        words.extend(only_reads(kind, &ctx.dir.join(spawn::REPORT))?.0);
    } else {
        words.extend(filled(ctx.folder, ctx.dir, &agent.args)?);
    }
    spec.program = command.program;
    spec.args = words;
    spec.env.extend(command.env);
    spec.env.extend(agents::session_agent_env(kind));
    spec.env.push(("PATH".to_owned(), path_with(&ctx.home.join("cli"))));
    if ctx.read_only {
        // Its rules are the only ones, whoever set some before.
        for (name, value) in only_reads(kind, &ctx.dir.join(spawn::REPORT))?.1 {
            spec.env.retain(|(other, _)| *other != name);
            spec.env.push((name, value));
        }
    }
    spec.conversation = conversation;
    Ok(())
}

/// The folder in which a conversation began. The Keeper wrote it, but the
/// file may have changed since: it must still be an allowed one.
fn first_folder(ctx: &RunCtx, resume: &Resume) -> Result<PathBuf, String> {
    let first = spawn::spec_of(resume.run).map_err(|e| format!("The run that began the conversation is gone: {e}"))?;
    let cwd = PathBuf::from(first.cwd);
    let refused = || format!("The folder {} is not allowed any more.", cwd.display());
    // Only an entry of `folders` may have `..`, and then as the file has it.
    let named = ctx.file.more.folders.iter().any(|folder| ctx.folder.join(folder) == cwd);
    if !named && cwd.components().any(|part| part == std::path::Component::ParentDir) {
        return Err(refused());
    }
    inside(ctx, &cwd).map_err(|why| format!("{} {why}", refused()))?;
    Ok(cwd)
}

/// Whether `folder` is, as the system sees it, in the group's folder or an
/// entry of `folders`: a link can lead out of an allowed folder.
fn inside(ctx: &RunCtx, folder: &Path) -> Result<(), String> {
    let found = real(folder)?;
    if found.starts_with(real(ctx.folder)?) || ctx.file.more.folders.iter().any(|name| listed(ctx.folder, name).is_ok_and(|entry| entry == found)) { Ok(()) } else { Err(format!("{} leads out of the folders that you approved, to {}.", folder.display(), found.display())) }
}

fn real(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path).map_err(|e| format!("The folder {} cannot be opened: {e}", path.display()))
}

/// The entry `name` of the approved `folders`, as the system sees it. One in the
/// group's folder can be changed for a link by a worker; the person approved
/// only its name.
pub(super) fn listed(group: &Path, name: &str) -> Result<PathBuf, String> {
    let entry = real(&group.join(name))?;
    if file::inside(name).is_ok() && !entry.starts_with(real(group)?) {
        return Err(format!("{name} leads out of the group's folder."));
    }
    Ok(entry)
}

/// A folder of the file: an entry of `folders`, or one in the group's folder.
fn approved_folder(ctx: &RunCtx, named: &str) -> Result<PathBuf, String> {
    let folder = if ctx.file.more.folders.iter().any(|folder| folder == named) {
        ctx.folder.join(named)
    } else {
        match named.trim() {
            "" | "." => return Ok(ctx.folder.to_owned()),
            named => ctx.folder.join(file::inside(named)?),
        }
    };
    inside(ctx, &folder)?;
    Ok(folder)
}

/// A program of the file as a full path, and its arguments.
fn program_run(ctx: &RunCtx, words: &[String]) -> Result<(String, Vec<String>), String> {
    program_in(ctx.folder, ctx.dir, words)
}

/// [`program_run`] of a program beside the runs (a guard, a meter, an alert),
/// in one list: `{run}` is the folder `dir`.
pub(super) fn small_program(folder: &Path, dir: &Path, words: &[String]) -> Result<Vec<String>, String> {
    let (program, args) = program_in(folder, dir, words)?;
    Ok([vec![program], args].concat())
}

fn program_in(folder: &Path, dir: &Path, words: &[String]) -> Result<(String, Vec<String>), String> {
    let (name, args) = words.split_first().filter(|(name, _)| !name.trim().is_empty()).ok_or("There is no program.")?;
    let path = Path::new(name);
    let found = if path.is_absolute() {
        path.to_owned()
    } else if name.contains(['/', '\\']) {
        folder.join(file::inside(name)?)
    } else {
        // Only a real program: `cmd.exe` would read the arguments of a batch script as commands.
        let exe = if cfg!(windows) && path.extension().is_none() { canvas_sys::host::exe_name(name) } else { name.clone() };
        crate::service::find_on_path(&exe).or_else(|| agents::find_installed(&exe)).ok_or_else(|| format!("The program {name} was not found."))?
    };
    if agents::is_batch(&found) {
        return Err(format!("{name} is a batch script, which cannot be started safely."));
    }
    Ok((text(&found)?, filled(folder, dir, args)?))
}

/// Fills `{run}` and `{folder}`, in one pass: a brace in a path stays as it is.
fn filled(folder: &Path, dir: &Path, args: &[String]) -> Result<Vec<String>, String> {
    let places = [("{run}", text(dir)?), ("{folder}", text(folder)?)];
    let fill = |arg: &String| {
        let (mut out, mut rest) = (String::new(), arg.as_str());
        while let Some((at, name, value)) = places.iter().filter_map(|(name, value)| Some((rest.find(name)?, name, value))).min_by_key(|(at, ..)| *at) {
            out += &rest[..at];
            out += value;
            rest = &rest[at + name.len()..];
        }
        out + rest
    };
    Ok(args.iter().map(fill).collect())
}

fn text(path: &Path) -> Result<String, String> {
    path.to_str().map(str::to_owned).ok_or_else(|| format!("{} is not a text.", path.display()))
}

fn short(text: &str) -> String {
    text.chars().take(60).collect()
}

/// `PATH` with the folder of the `atelier` command first.
fn path_with(cli: &Path) -> String {
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(cli.to_owned()).chain(std::env::split_paths(&old))).unwrap_or(old).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use canvas_model::works::keeper::spec::{Priority, StageMore};

    const CONVERSATION: &str = "12345678-1234-1234-1234-123456789abc";
    const SES: &str = "ses_e7fbbd911ffeOynBIm3IrWFsUl";
    const PROGRAMS: [&str; 4] = ["claude", "copilot", "opencode", "program"];

    fn setup() {
        // SAFETY: tests in this crate only read these variables (the other tests set the same values).
        unsafe {
            std::env::set_var("ATELIER_CLAUDE", r"C:\bin\claude.exe");
            std::env::set_var("ATELIER_COPILOT", r"C:\bin\copilot.exe");
            std::env::set_var("ATELIER_OPENCODE", r"C:\bin\opencode.exe");
        }
    }

    /// The factory "Paint app" with one agent of the program `program`.
    struct Paint {
        temp: Temp,
        dir: PathBuf,
        folder: PathBuf,
        file: EngineFile,
        settings: StepSettings,
        item: WorkItem,
        round: String,
    }

    fn paint(program: &str) -> Paint {
        setup();
        let temp = Temp::new("args");
        let (folder, dir) = (temp.join("Paint app"), temp.join("home").join("works").join("paint-app-1").join("runs").join("r7"));
        for made in [&folder.join("site"), &temp.join("assets"), &dir] {
            std::fs::create_dir_all(made).unwrap();
        }
        let program = if program == "program" { std::env::current_exe().unwrap().display().to_string() } else { program.to_owned() };
        let mut file = EngineFile::default();
        file.base.agents.insert("builder".into(), AgentSpec { program, model: "sonnet".into(), ..AgentSpec::default() });
        file.more.agents.insert("builder".into(), AgentMore { models: vec!["sonnet".into(), "opus".into()], efforts: vec!["low".into()], ..AgentMore::default() });
        file.more.folders = vec!["../assets".into()];
        let item = WorkItem { id: "APP-12".into(), title: "Blue".into(), ..WorkItem::default() };
        Paint { dir, folder, file, item, settings: StepSettings::default(), round: "3".into(), temp }
    }

    impl Paint {
        fn ctx(&self) -> RunCtx<'_> {
            RunCtx { home: self.temp.0.as_path(), key: "paint-app-1", dir: &self.dir, folder: &self.folder, file: &self.file, role: Role::Maker, agent: Some("builder"), program: None, settings: &self.settings, stage: Some("build"), loop_id: None, item: Some(&self.item), round: Some(&self.round), resume: None, read_only: false }
        }

        fn build(&self) -> Result<RunSpec, String> {
            build(&self.ctx())
        }

        fn more(&mut self) -> &mut AgentMore {
            self.file.more.agents.get_mut("builder").unwrap()
        }
    }

    /// The value of a variable after all of `env` (`None`: removed or never set).
    fn env<'a>(spec: &'a RunSpec, name: &str) -> Option<&'a str> {
        spec.env.iter().rev().find(|(n, _)| n.trim_start_matches('-') == name).filter(|(n, _)| !n.starts_with('-')).map(|(_, v)| v.as_str())
    }

    fn after<'a>(spec: &'a RunSpec, option: &str) -> Vec<&'a str> {
        spec.args.windows(2).filter(|w| w[0] == option).map(|w| w[1].as_str()).collect()
    }

    #[test]
    fn chat_turns_resume_the_provider_in_the_group_and_discussion_denies_actions() {
        for (program, id, flag) in [("claude", CONVERSATION, "-r"), ("copilot", CONVERSATION, "--session-id"), ("opencode", SES, "-s")] {
            let t = paint(program);
            let ctx = RunCtx { role: Role::Planner, item: None, stage: None, resume: Some(Resume { conversation: id, run: &t.dir }), read_only: true, ..t.ctx() };
            let spec = build_for(&ctx, true).unwrap();
            assert_eq!(after(&spec, flag), [id]);
            assert_eq!(Path::new(&spec.cwd), t.folder);
            assert!(!spec.args.iter().any(|a| FREE.contains(&a.as_str())));
            assert_eq!(spec.conversation.as_deref(), Some(id));
        }
    }

    #[test]
    fn outside_text_never_reaches_an_argument() {
        let evil = "--allow-all\" & calc & $(id) {run} \n--model x";
        for field in ["title", "text", "kind", "parent", "done_when", "id", "folder", "model", "effort", "agent", "round"] {
            for program in PROGRAMS {
                let mut t = paint(program);
                let evil = evil.to_owned();
                match field {
                    "title" => t.item.title = evil,
                    "text" => t.item.text = evil,
                    "kind" => t.item.kind = evil,
                    "parent" => t.item.parent = Some(evil),
                    "done_when" => t.item.done_when = vec![evil],
                    "id" => t.item.id = evil,
                    "folder" => t.settings.folder = Some(evil),
                    "model" => t.settings.model = Some(evil),
                    "effort" => t.settings.effort = Some(evil),
                    "agent" => t.settings.agent = Some(evil),
                    _ => t.round = evil,
                }
                match t.build() {
                    Ok(spec) => assert!(!spec.args.iter().chain(spec.env.iter().flat_map(|(n, v)| [n, v])).chain([&spec.cwd, &spec.program]).any(|a| a.contains("calc") || a.contains("--model x")), "{program}: {field}"),
                    Err(why) => assert!(["folder", "model", "effort", "agent"].contains(&field), "{program}: {field}: {why}"),
                }
            }
        }
    }

    #[test]
    fn a_step_chooses_only_from_the_lists() {
        let mut t = paint("claude");
        assert_eq!(after(&t.build().unwrap(), "--model"), ["sonnet"]);
        t.file.more.stages.insert("build".into(), StageMore { model: Some("opus".into()), limit_ms: 5, ..StageMore::default() });
        assert_eq!((after(&t.build().unwrap(), "--model"), t.build().unwrap().limit_ms), (vec!["opus"], 5));
        (t.settings.model, t.settings.effort, t.settings.folder) = (Some("sonnet".into()), Some("low".into()), Some("../assets".into()));
        let spec = t.build().unwrap();
        assert_eq!((after(&spec, "--model"), after(&spec, "--effort")), (vec!["sonnet"], vec!["low"]));
        assert!(Path::new(&spec.cwd).ends_with("assets"));
        for bad in ["Sonnet", "sonnet --allow-all", ""] {
            t.settings.model = Some(bad.into());
            assert!(t.build().is_err(), "{bad:?}");
        }
        t.settings = StepSettings { folder: Some("site".into()), ..StepSettings::default() };
        assert!(t.build().is_err(), "in the group's folder, but not in the list");
    }

    #[test]
    fn the_outer_session_is_removed() {
        let t = paint("claude");
        let spec = t.build().unwrap();
        for name in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_ENTRYPOINT", "COPILOT_AGENT_SESSION_ID", "TERM_PROGRAM", "WT_SESSION", "ATELIER_PASSIVE"] {
            assert!(spec.env.iter().any(|(n, _)| *n == format!("-{name}")) && env(&spec, name).is_none(), "{name}");
        }
        for name in ["CLAUDE_CONFIG_DIR", "COPILOT_HOME", "HTTPS_PROXY"] {
            assert!(!spec.env.iter().any(|(n, _)| n.trim_start_matches('-') == name), "{name} stays");
        }
        assert!(env(&spec, "PATH").unwrap().contains("cli"));
    }

    #[test]
    fn a_run_that_only_reads_can_write_its_report_and_nothing_else() {
        for (program, wanted) in [("claude", "--permission-mode"), ("copilot", "--deny-tool=shell"), ("opencode", "")] {
            let t = paint(program);
            let spec = build(&RunCtx { read_only: true, ..t.ctx() }).unwrap();
            let all = spec.args.join(" ");
            assert!(all.contains(wanted), "{all}");
            assert!(!["dangerously", "allow-all", "--auto", "yolo"].iter().any(|free| all.contains(free)), "{all}");
            let rules = env(&spec, "OPENCODE_PERMISSION").unwrap_or(&all).to_owned();
            assert!(rules.contains("r7/report.json"), "{rules}");
            assert!(spec.env.iter().filter(|(name, _)| name == "OPENCODE_PERMISSION").count() <= 1);
            // Arguments of the file come last, so they could open it again.
            let mut own = paint(program);
            let name = own.ctx().agent.unwrap().to_owned();
            own.file.base.agents.get_mut(&name).unwrap().args = vec!["--yolo".into()];
            assert!(!build(&RunCtx { read_only: true, ..own.ctx() }).unwrap().args.contains(&"--yolo".to_owned()));
            assert!(own.build().unwrap().args.contains(&"--yolo".to_owned()));
            let free = t.build().unwrap().args.join(" ");
            assert!(!free.contains("report.json"), "{free}");
        }
        assert!(build(&RunCtx { read_only: true, ..paint("program").ctx() }).unwrap_err().contains("only reads"));
        let (args, _) = only_reads(AgentKind::Claude, Path::new(r"C:\Data home\r7\report.json")).unwrap();
        assert!(args.last().unwrap().ends_with("Edit(//c/Data home/r7/report.json)"), "{args:?}");
    }

    #[test]
    fn a_stage_with_commands_starts_atelier_with_the_approved_programs() {
        let mut t = paint("claude");
        let exe = std::env::current_exe().unwrap().display().to_string();
        let commands = vec![Program { program: vec![exe.clone(), "a b".into(), "{run}".into()], limit_ms: 0 }, Program { program: vec![exe.clone()], limit_ms: 0 }];
        t.file.more.stages.insert("build".into(), StageMore { commands, ..StageMore::default() });
        t.settings.agent = Some("builder".into());
        let spec = t.build().unwrap();
        assert_eq!((spec.program.as_str(), spec.args.as_slice()), (exe.as_str(), ["factory".to_owned(), "commands".to_owned()].as_slice()));
        assert_eq!(spec.commands[0][1], "a b");
        assert!(!spec.commands[0][2].contains('{') && spec.commands[1].len() == 1, "{:?}", spec.commands);
        assert_eq!(env(&spec, ENV_RUN_DIR), Some(t.dir.to_string_lossy().as_ref()));
        assert!(spec.conversation.is_none());
        t.file.more.stages.get_mut("build").unwrap().commands[1].program = vec!["no-such-program-here".into()];
        assert!(t.build().unwrap_err().contains("no-such-program-here"));
    }

    #[test]
    fn no_questions() {
        let mut t = paint("program");
        let spec = t.build().unwrap();
        assert_eq!(["CI", "GIT_TERMINAL_PROMPT", "GCM_INTERACTIVE", "NO_COLOR"].map(|name| env(&spec, name).unwrap()), ["1", "0", "never", "1"]);
        t.more().env = [("CI".to_owned(), "false".to_owned()), ("LANG".to_owned(), "C".to_owned())].into();
        let spec = t.build().unwrap();
        assert_eq!((env(&spec, "CI"), env(&spec, "LANG"), env(&spec, "NO_COLOR")), (Some("false"), Some("C"), Some("1")));
    }

    #[test]
    fn a_variable_of_the_file_reaches_each_run_and_the_agents_own_wins() {
        let set = |all: &[(&str, &str)]| all.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        let mut t = paint("claude");
        t.file.more.env = set(&[("GIT_CONFIG_COUNT", "1"), ("LANG", "C"), ("CI", "2")]);
        t.more().env = set(&[("LANG", "de")]);
        let spec = t.build().unwrap();
        assert_eq!(["GIT_CONFIG_COUNT", "LANG", "CI", "NO_COLOR"].map(|name| env(&spec, name)), [Some("1"), Some("de"), Some("2"), Some("1")]);
        assert_eq!(spec.env.iter().filter(|(name, _)| name == "LANG").count(), 1);
        let exe = std::env::current_exe().unwrap().display().to_string();
        let program = Program { program: vec![exe], limit_ms: 7 };
        let spec = build(&RunCtx { agent: None, program: Some(&program), loop_id: Some("clean-up"), ..t.ctx() }).unwrap();
        assert_eq!(["GIT_CONFIG_COUNT", "LANG", "CI"].map(|name| env(&spec, name)), [Some("1"), Some("C"), Some("2")]);
        t.file.more.stages.entry("build".into()).or_default().commands = vec![program];
        assert_eq!(env(&t.build().unwrap(), "GIT_CONFIG_COUNT"), Some("1"));
    }

    #[test]
    fn run_id_and_folder() {
        let t = paint("claude");
        let spec = t.build().unwrap();
        let run = t.dir.display().to_string();
        assert_eq!((spec.id.as_str(), env(&spec, "ATELIER_SESSION"), env(&spec, "ATELIER_WORKS"), env(&spec, "ATELIER_RUN_DIR")), ("r7", Some("r7"), Some("paint-app-1"), Some(run.as_str())));
        assert_eq!((env(&spec, "ATELIER_STEP"), env(&spec, "ATELIER_ROUND"), env(&spec, "ATELIER_LOOP")), (Some("APP-12"), Some("3"), None));
        let spec = build(&RunCtx { loop_id: Some("clean-up"), item: None, round: None, stage: None, ..t.ctx() }).unwrap();
        assert_eq!((env(&spec, "ATELIER_STEP"), env(&spec, "ATELIER_ROUND"), env(&spec, "ATELIER_LOOP")), (None, None, Some("clean-up")));
        assert!(after(&spec, "--add-dir").contains(&run.as_str()));
    }

    #[test]
    fn denied_tools_for_each_program() {
        let deny = |program: &str| {
            let mut t = paint(program);
            t.more().denied = vec!["WebSearch".into(), "shell(git push)".into()];
            t.build()
        };
        assert_eq!(after(&deny("claude").unwrap(), "--disallowedTools"), ["WebSearch,shell(git push)"]);
        let copilot = deny("copilot").unwrap();
        for arg in ["--deny-tool=WebSearch", "--excluded-tools=WebSearch", "--deny-tool=shell(git push)"] {
            assert!(copilot.args.iter().any(|a| a == arg), "{arg}");
        }
        let opencode = deny("opencode").unwrap();
        let rules: serde_json::Value = serde_json::from_str(env(&opencode, "OPENCODE_PERMISSION").unwrap()).unwrap();
        assert_eq!(rules["WebSearch"], "deny");
        assert!(rules["external_directory"].is_object(), "beside the folders that it may use");
    }

    #[test]
    fn a_variable_can_name_the_folder_of_its_run() {
        let mut t = paint("claude");
        t.file.more.env = [("TMPDIR", "{run}/tmp"), ("temp", "{run}/tmp"), ("SEEN", "{folder}|{run}|{other}")].map(|(name, value)| (name.to_owned(), value.to_owned())).into();
        let own = t.dir.join("tmp").display().to_string();
        let spec = t.build().unwrap();
        assert_eq!((env(&spec, "TMPDIR"), env(&spec, "temp")), (Some(own.as_str()), Some(own.as_str())));
        assert_eq!(env(&spec, "SEEN"), Some(format!("{}|{}|{{other}}", t.folder.display(), t.dir.display()).as_str()));
        assert!(!t.dir.join("tmp").exists(), "its runner makes it");
    }

    #[test]
    fn a_denied_folder_of_windows_is_written_as_claude_reads_it() {
        for (rule, wanted) in [
            ("Edit(C:\\Work\\old/**)", "Edit(//c/Work/old/**)"),
            ("Read(/D:/x/**)", "Read(//d/x/**)"),
            ("Edit(//c/Work/**)", "Edit(//c/Work/**)"),
            ("Edit(docs/**)", "Edit(docs/**)"),
            ("Bash(C:\\tools\\pay.exe *)", "Bash(C:\\tools\\pay.exe *)"),
            ("WebSearch", "WebSearch"),
        ] {
            let mut t = paint("claude");
            t.more().denied = vec![rule.into()];
            assert_eq!(after(&t.build().unwrap(), "--disallowedTools"), [wanted]);
        }
    }

    #[test]
    fn a_program_that_cannot_deny_tools_is_an_error() {
        let mut t = paint("program");
        t.more().denied = vec!["WebSearch".into()];
        assert!(t.build().unwrap_err().contains("denied"));
    }

    #[test]
    fn prompt_by_standard_input_or_by_file() {
        for program in PROGRAMS {
            let mut t = paint(program);
            let asks = |spec: &RunSpec| spec.args.iter().any(|a| a.contains("prompt.md"));
            let by_file = t.build().unwrap();
            assert_eq!((asks(&by_file), by_file.stdin), (program != "program", None), "{program}");
            t.more().prompt_by = PromptBy::Stdin;
            let by_stdin = t.build().unwrap();
            assert_eq!((asks(&by_stdin), by_stdin.stdin.as_deref()), (false, Some("prompt.md")), "{program}");
            assert_eq!(by_stdin.args.iter().any(|a| a == "-p"), program == "claude", "{program}");
        }
    }

    #[test]
    fn the_first_words_name_the_working_folder() {
        for program in PROGRAMS.into_iter().filter(|program| *program != "program") {
            let mut t = paint(program);
            for asked in [None, Some("../assets".to_owned())] {
                t.settings.folder = asked;
                let spec = t.build().unwrap();
                let words = spec.args.iter().find(|arg| arg.contains("prompt.md")).unwrap();
                assert!(words.contains(&format!("Your working folder is {}:", spec.cwd)), "{program}: {words}");
            }
        }
    }

    #[test]
    fn extra_folders_are_approved_ones() {
        for program in ["claude", "copilot"] {
            let mut t = paint(program);
            t.more().add_folders = vec!["../assets".into(), "site".into()];
            let spec = t.build().unwrap();
            let dirs = after(&spec, "--add-dir");
            assert!(["assets", "site"].iter().all(|name| dirs.iter().any(|dir| Path::new(dir).ends_with(name))), "{program}: {dirs:?}");
            t.more().add_folders = vec!["../other".into()];
            assert!(t.build().is_err());
        }
    }

    #[test]
    fn low_priority_by_default() {
        let mut t = paint("claude");
        assert_eq!(t.build().unwrap().priority, Priority::Low);
        t.more().priority = Priority::Normal;
        assert_eq!(t.build().unwrap().priority, Priority::Normal);
    }

    #[test]
    fn a_program_gets_its_arguments_with_the_two_places_filled_once() {
        let t = paint("claude");
        let exe = std::env::current_exe().unwrap().display().to_string();
        let run = |words: &[&str]| build(&RunCtx { agent: None, program: Some(&Program { program: words.iter().map(|w| (*w).to_owned()).collect(), limit_ms: 7 }), ..t.ctx() });
        let spec = run(&[&exe, "--in={folder}", "{run}/x", "{title}"]).unwrap();
        assert_eq!(spec.args, [format!("--in={}", t.folder.display()), format!("{}/x", t.dir.display()), "{title}".into()]);
        assert_eq!((spec.program, spec.limit_ms, spec.cwd), (exe.clone(), 7, t.folder.display().to_string()));
        assert!(!run(&[&exe]).unwrap().plain_loop, "this one is of a step");
        let exe_loop = Program { program: vec![exe.clone()], limit_ms: 7 };
        let of_loop = |agent, program| build(&RunCtx { role: Role::Loop, loop_id: Some("look"), item: None, stage: None, agent, program, ..t.ctx() }).unwrap().plain_loop;
        assert!(of_loop(None, Some(&exe_loop)) && !of_loop(t.ctx().agent, None), "an agent is no program of a loop");
        assert!(run(&["tools/look.cmd"]).unwrap_err().contains("batch"));
        assert!(run(&["../look"]).is_err() && run(&["no-such-program-here"]).is_err() && run(&[]).is_err());
        assert!(Path::new(&run(&["tools/look"]).unwrap().program).starts_with(&t.folder));
        // A step whose agent a person chose runs that agent and not the program.
        let settings = StepSettings { agent: Some("builder".into()), ..StepSettings::default() };
        assert!(build(&RunCtx { agent: None, program: Some(&Program { program: vec!["x".into()], limit_ms: 0 }), settings: &settings, ..t.ctx() }).unwrap().conversation.is_some());
    }

    #[test]
    fn continue_uses_the_programs_own_way() {
        for (program, id, words) in [("claude", CONVERSATION, ["-r", CONVERSATION]), ("copilot", CONVERSATION, ["--session-id", CONVERSATION]), ("opencode", SES, ["-s", SES])] {
            let t = paint(program);
            let first = t.dir.with_file_name("r1");
            let begun = RunSpec { cwd: t.folder.join("site").display().to_string(), ..RunSpec::default() };
            spawn::prepare(&first, &begun, "").unwrap();
            let resume = |conversation| build(&RunCtx { resume: Some(Resume { conversation, run: &first }), ..t.ctx() });
            let spec = resume(id).unwrap();
            assert!(spec.args.windows(2).any(|w| w == words), "{program}: {:?}", spec.args);
            assert_eq!((spec.conversation.as_deref(), &spec.cwd), (Some(id), &begun.cwd), "the folder of the first run");
            for bad in ["", "--continue", "ses_", "1234"] {
                assert!(resume(bad).is_err(), "{program}: {bad}");
            }
            let listed = t.folder.join("../assets").display().to_string();
            spawn::prepare(&first, &RunSpec { cwd: listed.clone(), ..RunSpec::default() }, "").unwrap();
            assert_eq!(resume(id).unwrap().cwd, listed, "an entry of folders");
            let site = t.folder.join("site");
            for bad in [t.temp.display().to_string(), t.folder.join("..").display().to_string(), site.join("..").join("..").display().to_string(), t.folder.join("gone").display().to_string()] {
                spawn::prepare(&first, &RunSpec { cwd: bad.clone(), ..RunSpec::default() }, "").unwrap();
                assert!(resume(id).is_err(), "{bad} is not allowed any more");
            }
        }
        let mut t = paint("claude");
        t.file.base.agents.get_mut("builder").unwrap().args = vec!["--resume=x".into()];
        assert!(t.build().is_err(), "the file cannot choose a conversation");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_lead_out_of_an_approved_folder() {
        let mut t = paint("claude");
        let away = t.temp.join("away");
        std::fs::create_dir(&away).unwrap();
        for (name, to) in [("out", &away), ("listed", &away), ("near", &t.folder.join("site"))] {
            std::os::unix::fs::symlink(to, t.folder.join(name)).unwrap();
        }
        t.file.more.folders.push("listed".into());
        let folder = |name: &str| approved_folder(&t.ctx(), name);
        for good in ["site", "near", "../assets", "."] {
            assert!(folder(good).is_ok(), "{good}: {:?}", folder(good));
        }
        for bad in ["out", "listed", "missing"] {
            assert!(folder(bad).is_err(), "{bad}");
        }
        assert!(folder("out").unwrap_err().contains("leads out"));
    }

    #[test]
    fn only_names_of_secrets_are_in_the_file_of_a_run() {
        let mut t = paint("claude");
        t.more().secrets = [("TRACKER_KEY".to_owned(), "tracker".to_owned())].into();
        let spec = t.build().unwrap();
        assert_eq!(spec.secrets, [("TRACKER_KEY".to_owned(), "tracker".to_owned())]);
        assert!(env(&spec, "TRACKER_KEY").is_none());
    }
}
