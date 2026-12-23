// SPDX-License-Identifier: GPL-3.0-only
//! `Panelin5KService.exe`: the display service.
//!
//! * no argument or `service`: started by the Service Control Manager (the installed service);
//! * `run`: the same in the foreground of an elevated console (development; Ctrl+C stops it);
//! * `install` / `uninstall` / `status`: manage the service (administrator rights). `install` registers this exe as an
//!   automatic LocalSystem service with recovery options (restart after 1 s, 5 s, then 30 s) and starts it.
//!
//! What it does: see the library (`lib.rs`) and `panelin5k_windows::vdproto`.
use panelin5k_service::pipe::{Config, Listener};
use panelin5k_service::{disable_leftover, Shared, SystemBackend};
use panelin5k_windows::applog;
use std::ffi::OsString;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

const NAME: &str = "Panelin5KService";
const DISPLAY_NAME: &str = "Panelin5K Display Service";
const DESCRIPTION: &str = "Creates and removes the Panelin5K virtual display for the Panelin5K app, which does not run with administrator rights.";

fn log_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into())).join("Panelin5K").join("Service")
}

fn open_log() {
    if let Err(e) = applog::init(&log_dir(), false) { eprintln!("cannot open the service log: {e}"); }
}

/// Starts the pipe server and returns what must be kept alive.
fn start() -> std::io::Result<(Arc<Shared>, Listener)> {
    disable_leftover();
    let shared = Arc::new(Shared::new(SystemBackend));
    let listener = Listener::start(Config::system(), shared.clone())?;
    applog::info(&format!("service: {NAME} {} listening on {}", env!("CARGO_PKG_VERSION"), panelin5k_windows::vdproto::PIPE_NAME));
    Ok((shared, listener))
}

define_windows_service!(ffi_service_main, service_main);

fn service_main(_args: Vec<OsString>) {
    open_log();
    if let Err(e) = run_service() { applog::error(&format!("service: {e}")); }
}

fn run_service() -> Result<(), Box<dyn std::error::Error>> {
    let (tx, rx) = mpsc::channel::<()>();
    let handler = service_control_handler::register(NAME, move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown | ServiceControl::Preshutdown => { let _ = tx.send(()); ServiceControlHandlerResult::NoError }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    let status = |state, accept, wait: u32, code: u32| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS, current_state: state, controls_accepted: accept, exit_code: ServiceExitCode::Win32(code),
        checkpoint: 0, wait_hint: Duration::from_secs(wait as u64), process_id: None,
    };
    handler.set_service_status(status(ServiceState::StartPending, ServiceControlAccept::empty(), 10, 0))?;
    let (shared, mut listener) = match start() {
        Ok(x) => x,
        Err(e) => {
            applog::error(&format!("service: cannot start: {e}"));
            handler.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), 0, 1))?;
            return Err(e.into());
        }
    };
    handler.set_service_status(status(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN | ServiceControlAccept::PRESHUTDOWN, 0, 0))?;
    let _ = rx.recv();
    handler.set_service_status(status(ServiceState::StopPending, ServiceControlAccept::empty(), 15, 0))?;
    shared.shutdown();
    listener.stop();
    applog::info("service: stopped");
    handler.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), 0, 0))?;
    Ok(())
}

fn install() -> Result<(), Box<dyn std::error::Error>> {
    let exe = std::env::current_exe()?;
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let info = ServiceInfo {
        name: NAME.into(), display_name: DISPLAY_NAME.into(), service_type: ServiceType::OWN_PROCESS, start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal, executable_path: exe, launch_arguments: vec!["service".into()], dependencies: vec![],
        account_name: None, account_password: None, // LocalSystem
    };
    let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS;
    let svc = match mgr.create_service(&info, access) {
        Ok(s) => s,
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1073) => { // ERROR_SERVICE_EXISTS: bring it up to date
            let s = mgr.open_service(NAME, access)?;
            s.change_config(&info)?;
            s
        }
        Err(e) => return Err(e.into()),
    };
    svc.set_description(DESCRIPTION)?;
    // Recovery: restart after 1 s, 5 s, then 30 s; the failure count resets after a day. Also for exits with an error code.
    svc.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86400)),
        reboot_msg: None, command: None,
        actions: Some(vec![
            ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(1) },
            ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(5) },
            ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(30) },
        ]),
    })?;
    svc.set_failure_actions_on_non_crash_failures(true)?;
    if svc.query_status()?.current_state != ServiceState::Running { svc.start::<&str>(&[])?; }
    println!("{NAME} installed and started ({})", std::env::current_exe()?.display());
    Ok(())
}

fn uninstall() -> Result<(), Box<dyn std::error::Error>> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = match mgr.open_service(NAME, ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_STATUS) {
        Ok(s) => s,
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => { println!("{NAME} is not installed"); return Ok(()); }
        Err(e) => return Err(e.into()),
    };
    if svc.query_status()?.current_state != ServiceState::Stopped { let _ = svc.stop(); }
    for _ in 0..50 {
        if svc.query_status()?.current_state == ServiceState::Stopped { break; }
        std::thread::sleep(Duration::from_millis(200));
    }
    svc.delete()?;
    println!("{NAME} removed");
    Ok(())
}

fn status() -> Result<(), Box<dyn std::error::Error>> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    match mgr.open_service(NAME, ServiceAccess::QUERY_STATUS) {
        Ok(s) => println!("{NAME}: {:?}", s.query_status()?.current_state),
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => println!("{NAME}: not installed"),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    let r: Result<(), Box<dyn std::error::Error>> = match arg.as_str() {
        "" | "service" => service_dispatcher::start(NAME, ffi_service_main).map_err(Into::into),
        "run" => {
            let (shared, mut listener) = match start() { Ok(x) => x, Err(e) => { eprintln!("cannot start: {e}"); std::process::exit(1) } };
            println!("serving {} (Enter stops)", panelin5k_windows::vdproto::PIPE_NAME);
            let mut s = String::new();
            let _ = std::io::stdin().read_line(&mut s);
            shared.shutdown();
            listener.stop();
            Ok(())
        }
        "install" => install(),
        "uninstall" => uninstall(),
        "status" => status(),
        _ => { eprintln!("usage: Panelin5KService.exe install | uninstall | status | run"); std::process::exit(2) }
    };
    if let Err(e) = r { eprintln!("Panelin5KService: {e}"); std::process::exit(1); }
}
