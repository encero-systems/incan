//! What a starter leaves running when its console interrupts it or it is ended from outside.

use super::spawn_detached;
use crate::{ProcessGroup, ended_by_kill};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod closing_console;

/// What a copy of the test program does, as the child of a test below.
const ROLE: &str = "INCAN_TEST_SURVIVAL_ROLE";
/// The console event a starter sends to its own console, as `GenerateConsoleCtrlEvent` numbers it.
const EVENT: &str = "INCAN_TEST_SURVIVAL_EVENT";
/// The file a starter writes its children's ids to, for a caller that has no pipe to it.
const IDS: &str = "INCAN_TEST_SURVIVAL_IDS";
/// What a child prints once it runs.
const RUNNING: &str = "the child runs";
/// How long a child of these tests lives when nothing ends it.
const LIFE: Duration = Duration::from_secs(12);
/// `CREATE_NO_WINDOW`: a console of its own that is not shown.
const HIDDEN_CONSOLE: u32 = 0x0800_0000;
/// `CTRL_C_EVENT` and `CTRL_BREAK_EVENT`.
const INTERRUPTS: [u32; 2] = [0, 1];
/// `STATUS_CONTROL_C_EXIT`, the status of a program that either key ended.
const INTERRUPTED: i32 = 0xC000_013A_u32.cast_signed();

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Without a handler, whether this process and those it starts ignore Ctrl+C (1) or not (0); 0 on failure.
    fn SetConsoleCtrlHandler(handler: *const std::ffi::c_void, ignore: i32) -> i32;
    /// Send an interrupt to the processes of this process's console; 0 on failure.
    fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
}

/// A copy of the test program that plays `role`, with no streams of the caller's.
fn copy(role: &str) -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["detached_process::survival_tests::a_copy_plays_its_role", "--exact"])
        .arg("--nocapture")
        .env(ROLE, role)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// Start a child with `spawn` and return what that returns once the child runs. Windows sends an interrupt only to the
/// processes that have joined the console, which a new one does while it loads, so an interrupt sent before that misses
/// it.
fn running_child<Group>(
    spawn: impl FnOnce(&mut Command) -> std::io::Result<(Child, Group)>,
) -> Result<(Child, Group), Box<dyn std::error::Error>> {
    let (mut child, group) = spawn(copy("child")?.stdout(Stdio::piped()))?;
    let output = child.stdout.take().ok_or("the child has no output")?;
    for line in BufReader::new(output).lines() {
        if line?.ends_with(RUNNING) {
            return Ok((child, group));
        }
    }
    Err("the child ended before it ran".into())
}

/// The child. A run without a role does nothing.
///
/// A starter starts a service, a group, and a group that ends with its owner, starts a waiting run without a
/// console-ready barrier, prints their four process ids, and interrupts its own console when it is told to.
#[test]
fn a_copy_plays_its_role() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::var(ROLE).as_deref() {
        Ok("child") => {
            println!("\n{RUNNING}");
            std::thread::sleep(LIFE);
        }
        Ok("starter") => {
            // Whoever ran the tests may ignore Ctrl+C, and a process inherits that.
            // SAFETY: the call changes one attribute of this process.
            if unsafe { SetConsoleCtrlHandler(std::ptr::null(), 0) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let service = spawn_detached(&mut copy("child")?, None)?;
            let (grouped, _group) = running_child(ProcessGroup::spawn)?;
            let (owned, owner) = running_child(ProcessGroup::spawn)?;
            owner.end_with_owner()?;
            // No console-ready barrier: an interrupt immediately after this start may miss the run child.
            let (run, _run_owner) = crate::process_group::start_run(&mut copy("child")?)?;
            let ids = format!("{} {} {} {}", service.id(), grouped.id(), owned.id(), run.id());
            match std::env::var_os(IDS) {
                Some(path) => {
                    let written = std::path::Path::new(&path).with_extension("written");
                    std::fs::write(&written, ids)?;
                    std::fs::rename(written, path)?;
                }
                None => println!("\nstarted {ids}"),
            }
            if let Ok(event) = std::env::var(EVENT) {
                // SAFETY: the call takes plain integers, and group 0 is every process of this console.
                if unsafe { GenerateConsoleCtrlEvent(event.parse()?, 0) } == 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
            std::thread::sleep(LIFE);
        }
        _ => {}
    }
    Ok(())
}

/// A starter in a console of its own, with the ids of its service, its group's child, its owned group's child and its
/// waiting run child.
fn starter(event: Option<u32>) -> Result<(Child, [u32; 4]), Box<dyn std::error::Error>> {
    let mut command = copy("starter")?;
    command.creation_flags(HIDDEN_CONSOLE).stdout(Stdio::piped());
    if let Some(event) = event {
        command.env(EVENT, event.to_string());
    }
    let mut child = command.spawn()?;
    let output = child.stdout.take().ok_or("the starter has no output")?;
    for line in BufReader::new(output).lines() {
        if let Some(ids) = line?.strip_prefix("started ") {
            return Ok((child, children(ids)?));
        }
    }
    Err("the starter started nothing".into())
}

/// The four process ids of a starter's text.
fn children(ids: &str) -> Result<[u32; 4], Box<dyn std::error::Error>> {
    let ids = ids.split(' ').map(str::parse).collect::<Result<Vec<u32>, _>>()?;
    Ok(ids.try_into().map_err(|_| "the starter named other children")?)
}

/// Which of `ids` still run once those of `ending` have ended or five seconds have passed. All are ended then.
fn survivors(ids: [u32; 4], ending: &[usize]) -> Result<[bool; 4], Box<dyn std::error::Error>> {
    let listed = || -> std::io::Result<[bool; 4]> {
        let running = crate::process_arguments()?;
        Ok(ids.map(|id| running.iter().any(|(listed, _)| *listed == id)))
    };
    let until = Instant::now() + Duration::from_secs(5);
    let mut alive = listed()?;
    while ending.iter().any(|&index| alive[index]) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
        alive = listed()?;
    }
    for (id, _) in ids.iter().zip(alive).filter(|(_, alive)| *alive) {
        Command::new("taskkill")
            .args(["/f", "/pid", &id.to_string()])
            .output()?;
    }
    Ok(alive)
}

/// Ctrl+C and Ctrl+Break end a starter and the groups in its console, and leave its service.
#[test]
fn an_interrupt_ends_a_group_and_leaves_a_service() -> Result<(), Box<dyn std::error::Error>> {
    for event in INTERRUPTS {
        let (mut child, ids) = starter(Some(event))?;
        assert_eq!(child.wait()?.code(), Some(INTERRUPTED), "event {event}");
        assert_eq!(
            survivors(ids, &[1, 2, 3])?,
            [true, false, false, false],
            "event {event}"
        );
    }
    Ok(())
}

/// A starter that is ended from outside leaves its service and its group; only a group that was told to end with its
/// owner is gone.
#[test]
fn only_an_owned_group_ends_with_a_starter_that_is_ended() -> Result<(), Box<dyn std::error::Error>> {
    let (mut child, ids) = starter(None)?;
    child.kill()?;
    child.wait()?;
    assert_eq!(survivors(ids, &[2, 3])?, [true, true, false, false]);
    Ok(())
}

/// Dropping an owned group ends its child, and that is not taken for the owner's kill.
#[test]
fn dropping_an_owned_group_ends_it() -> Result<(), Box<dyn std::error::Error>> {
    let begun = Instant::now();
    let (mut child, group) = ProcessGroup::spawn_without_window(&mut copy("child")?)?;
    group.end_with_owner()?;
    drop(group);
    let status = child.wait()?;
    assert!(begun.elapsed() < LIFE / 2, "the child ran to its end");
    assert!(!ended_by_kill(status));
    Ok(())
}

/// A closing console ends the starter and its foreground groups, while a detached service remains alive.
#[test]
fn a_closed_console_ends_a_group_and_leaves_a_service() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let named = folder.path().join("ids");
    let console = closing_console::ClosingConsole::start("starter", &[(IDS, &named)])?;
    let until = Instant::now() + LIFE;
    while !named.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ids = children(&std::fs::read_to_string(&named)?)?;
    assert_eq!(console.close()?, INTERRUPTED);
    assert_eq!(survivors(ids, &[1, 2, 3])?, [true, false, false, false]);
    Ok(())
}
