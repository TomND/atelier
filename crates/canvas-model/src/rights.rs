//! Service entry rights. Typed lists are exhaustive: adding a variant requires
//! a decision here. Unknown words grant nothing. Object ownership, revisions
//! and the approved chat account are checked by the handler as well.

use crate::rpc::Request;
use crate::works::{ControlAct, LoopAct, Op, QueueAct, SourceOp, TellKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Right {
    Refused,
    Client,
    LocalPipe,
    Window,
    Person,
    Proposal,
    Reduce,
    Command,
    Session,
    ReviewAgent,
    Export,
    ChatControl,
    Service,
    Board,
}

use Right::*;

/// The outer bus envelope. Nested operations have their own rights below;
/// sending an envelope alone does not grant any of them.
pub fn bus(action: &str, op: &str) -> Right {
    match (action, op) {
        ("reports", "read" | "unread" | "read_all" | "wish" | "delete") | ("restore", "cancel")
        | ("run" | "resume" | "discard_mail" | "pause" | "emit" | "effect_ack" | "stop", _)
        | ("works" | "todos" | "sources" | "prs" | "reviews", _) => Client,
        _ => Refused,
    }
}

/// Board and item rights depend on the group, claim, actor and level. The
/// book enforces those rules also for commands and internal service edits.
pub fn todo(op: &crate::todos::TodoOp) -> Right {
    use crate::todos::TodoOp::*;
    match op {
        SourceChanged { .. } => Service,
        GoodMany { .. } => Person,
        DecideMany { .. } => Window,
        AddBoard { .. } | UpdateBoard { .. } | MoveBoard { .. } | LinkBoard { .. } | DeleteBoard { .. } | Add(_) | Update(_) | Move { .. }
        | Accept { .. } | Decline { .. } | Claim { .. } | Release { .. } | Note { .. } | Check { .. } | AddCheck { .. } | Link { .. } | Unlink { .. }
        | Relate { .. } | Unrelate { .. } | Submit { .. } | Done { .. } | Cancel { .. } | Reopen { .. } | Delete { .. } | SetMirror { .. }
        | Import { .. } | EditCheck { .. } | RemoveCheck { .. } | Verdict { .. } | SetLevel { .. } | KeepSteps { .. } | Candidates { .. }
        | Merge { .. } | NotNow { .. } | AddProof { .. } | SetDone { .. } => Board,
    }
}

pub fn rpc(request: &Request) -> Right {
    use Request::*;
    match request {
        PairCode { .. } | RemoteClients | RemoteRevoke { .. } => LocalPipe,
        Info | ConfigSnapshot { .. } | ConfigSetEnabled { .. } | ConfigRemove { .. } | PluginUpdate { .. } | SkillAdd { .. }
        | McpAdd { .. } | ConfigSet { .. } | ConfigUnset { .. } | CliCommand { .. } | RestoreMouse | Automations { .. }
        | AutomationsDir { .. } | AutomationSetEnabled { .. } | TaskSetEnabled { .. } | TaskRun { .. } | NewestMatches { .. }
        | Tails { .. } | VsCodeScan { .. } | MigratePlan | MigrateApply { .. } | ListDir { .. } | PathInfo { .. } | DirsExist { .. }
        | ReadText { .. } | OpenFolder { .. } | OpenTarget { .. } | GitProbe { .. } | WorktreeAdd { .. } | HasHistory { .. }
        | Fork { .. } | Transcript { .. } | PrepareGroup { .. } | EnsureCatalog { .. } | DoctorFolder | CreatePassive { .. }
        | DocBackup { .. } | DocBackups { .. } | SetClipboardImage { .. } | Upload { .. } | ListEntries { .. } | CreateCanvasAgent { .. }
        | CanvasSkills { .. } | CreateCanvasSkill { .. } | Reports | ReportContent { .. } | NotebookInfo { .. } | NotebookList { .. }
        | NoteRead { .. } | NoteWrite { .. } | NoteRevs { .. } | ReadBytes { .. } | NoteMkdir { .. } | NoteRename { .. }
        | NoteTrash { .. } | NoteSearch { .. } | SkillSources { .. } | VmList | VmPool | VmImages | VmAction { .. } | VmImageBuild { .. }
        | VmBudget | VmPackStatus | SourceTickets { .. } | SourceTicket { .. } | ClosedTodos { .. } | ClosedTodo { .. } | SourceChat { .. } | FactoryRuns { .. } => Client,
    }
}

pub fn factory(op: &Op) -> Right {
    match op {
        Op::Tell { kind: TellKind::Task | TellKind::Live, .. } => Proposal,
        Op::Control { act: ControlAct::Pause | ControlAct::StopNow, .. } => Reduce,
        Op::Queue { act, .. } | Op::QueueMany { act, .. } => match act {
            QueueAct::Hold { .. } => Reduce,
            QueueAct::Release | QueueAct::Aside { .. } | QueueAct::First | QueueAct::Last | QueueAct::Exempt { .. } => Person,
        },
        Op::Loop { act, .. } => match act {
            LoopAct::Unknown => Refused,
            LoopAct::Run | LoopAct::Pause | LoopAct::Resume | LoopAct::Retire | LoopAct::Keep | LoopAct::Up | LoopAct::Down => Person,
        },
        Op::Control { act: ControlAct::Resume | ControlAct::Budget { .. } | ControlAct::Named { .. } | ControlAct::EndLive
            | ControlAct::EndEmergency | ControlAct::Claim { .. } | ControlAct::ClaimNow { .. } | ControlAct::Release { .. } | ControlAct::CloseAlert { .. }, .. }
        | Op::Tell { kind: TellKind::Rule | TellKind::Question | TellKind::Chat, .. }
        | Op::Answer { .. } | Op::AnswerLines { .. } | Op::AskBack { .. } | Op::Reopen { .. } | Op::RoundStart { .. }
        | Op::RoundNote { .. } | Op::RoundEnd { .. } | Op::Undo { .. } | Op::LoopFeedback { .. } | Op::PinTile { .. }
        | Op::Feedback { .. } | Op::FeedbackAnswer { .. } | Op::FeedbackRead { .. }
        | Op::Connect { .. } | Op::Disconnect { .. } | Op::Approve { .. } | Op::ConnectTask { .. } | Op::Offer { .. }
        | Op::Standing { .. } | Op::TakeOver { .. } | Op::Example { .. } => Person,
    }
}

pub fn source(op: &SourceOp) -> Right {
    match op {
        SourceOp::Connect { .. } | SourceOp::SetOwners { .. } | SourceOp::Answer { .. } | SourceOp::Use { .. }
        | SourceOp::TakeText { .. } | SourceOp::KeepText { .. } | SourceOp::SetWriteBack { on: true, .. } | SourceOp::SetSort { on: true, .. } => Person,
        SourceOp::Remove { .. } | SourceOp::CheckNow { .. } | SourceOp::ProposeComment { .. } | SourceOp::TestMessage { .. }
        | SourceOp::SetWriteBack { on: false, .. } | SourceOp::SetSort { on: false, .. } => Window,
    }
}

/// The inbox also recognizes `import` to explain why it is refused.
pub fn command(route: &str, verb: &str) -> Right {
    match (route, verb) {
        ("works", "status" | "metrics" | "inspect" | "asks" | "outputs" | "overview" | "priorities" | "now") | ("ask", "new" | "list" | "show" | "withdraw")
        | ("prs", "track" | "check" | "dispatch") | ("reviews", "handoff") => Command,
        ("works", "request" | "standing") => Proposal,
        ("works", "pause" | "hold" | "stop") => Reduce,
        ("works", "resume") => ChatControl,
        ("works", "view-set" | "view-undo" | "approve" | "connect" | "import" | "end-emergency" | "pin" | "unpin" | "loop-up" | "loop-down" | "loop-keep" | "decide" | "feedback") | ("ask", "answer") => Person,
        ("works", "export") => Export,
        ("prs", "untrack" | "dismiss" | "retry" | "reassign") | ("reviews", "done" | "dismiss") => Session,
        ("reviews", "approve" | "dismiss-message") => Person,
        ("reviews", "draft" | "sent" | "needs-you" | "failed" | "checked" | "request" | "assign" | "unwatch" | "check-now") => ReviewAgent,
        _ => Refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_entries_have_no_right_even_for_a_person() {
        assert_eq!(bus("unknown", "read"), Refused);
        assert_eq!(bus("reports", "unknown"), Refused);
        for route in ["works", "ask", "prs", "reviews"] {
            assert_eq!(command(route, "unknown"), Refused);
        }
        // Owner decision 2026-12-31: explicit delegated decisions, not general commands.
        assert_eq!(command("ask", "answer"), Person);
        assert_eq!(command("works", "approve"), Person);
        assert_eq!(factory(&Op::Loop { factory: "f".into(), id: "l".into(), act: LoopAct::Unknown }), Refused);
    }
}
