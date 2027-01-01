use crate::backend::{
    collect_output, collect_output_with_wait, create_landlock_ruleset,
    create_landlock_ruleset_with, install_landlock, install_landlock_with, landlock_pre_exec,
    landlock_rules, landlock_rules_with_open, open_landlock_rule_path, run, runtime,
    runtime_command_roots_for_executable, LandlockCall,
};
use crate::Backend;
use std::fs;
use std::io;
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[test]
fn sandbox_policy_environment_passes_allowlisted_hosts_and_applies_assignments() {
    let host_path = std::env::var("PATH")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    let direct_name = "OPEN_CONTRACT_TEST_DIRECT_INHERIT";
    let unlisted_name = "OPEN_CONTRACT_TEST_UNLISTED_INHERIT";
    let prior_direct = std::env::var_os(direct_name);
    let prior_unlisted = std::env::var_os(unlisted_name);
    std::env::set_var(direct_name, "external-value");
    std::env::set_var(unlisted_name, "must-not-pass");

    let runtime_manifest = tempfile::NamedTempFile::new().expect("runtime manifest");
    fs::write(
        runtime_manifest.path(),
        "version: 1\nenvironment: {inherit: [PATH, OPEN_CONTRACT_TEST_DIRECT_INHERIT]}\n",
    )
    .expect("write runtime policy");
    let inherited = crate::backend::resolve_runtime_environment(
        Backend::Bubblewrap,
        Some(runtime_manifest.path()),
        None,
        &std::collections::BTreeMap::new(),
    )
    .expect("runtime inheritance");
    assert_eq!(inherited.get("PATH"), Some(&host_path));
    assert_eq!(
        inherited.get(direct_name).map(String::as_str),
        Some("external-value")
    );
    assert!(!inherited.contains_key(unlisted_name));

    fs::write(
        runtime_manifest.path(),
        "version: 1\nenvironment: {inherit: [PATH], assignments: [{name: PATH, value: /runtime/tool/bin}]}\n",
    )
    .expect("write overriding runtime policy");
    let overridden = crate::backend::resolve_runtime_environment(
        Backend::Bubblewrap,
        Some(runtime_manifest.path()),
        None,
        &std::collections::BTreeMap::new(),
    )
    .expect("runtime assignment");
    assert_eq!(
        overridden.get("PATH").map(String::as_str),
        Some("/runtime/tool/bin")
    );

    match prior_direct {
        Some(value) => std::env::set_var(direct_name, value),
        None => std::env::remove_var(direct_name),
    }
    match prior_unlisted {
        Some(value) => std::env::set_var(unlisted_name, value),
        None => std::env::remove_var(unlisted_name),
    }
}

#[test]
fn sandbox_policy_strict_defaults_to_required_and_can_skip_missing_paths() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let missing_host_path = temporary.path().join("optional-host-root");
    let runtime_manifest = tempfile::NamedTempFile::new().expect("runtime manifest");
    fs::write(
        runtime_manifest.path(),
        format!(
            "version: 1\nfilesystem: {{read: [{}]}}\n",
            missing_host_path.display()
        ),
    )
    .expect("write strict runtime policy");
    let strict_error = crate::backend::resolve_runtime_environment(
        Backend::Landlock,
        Some(runtime_manifest.path()),
        None,
        &std::collections::BTreeMap::new(),
    )
    .expect_err("strict defaults to true");
    assert!(strict_error.contains("is unavailable"));

    fs::write(
        runtime_manifest.path(),
        format!(
            "version: 1\nstrict: false\nfilesystem: {{read: [{}]}}\n",
            missing_host_path.display()
        ),
    )
    .expect("write non-strict runtime policy");
    crate::backend::resolve_runtime_environment(
        Backend::Landlock,
        Some(runtime_manifest.path()),
        None,
        &std::collections::BTreeMap::new(),
    )
    .expect("non-strict runtime skips an unavailable host path");

    let adapter = temporary.path().join("adapter");
    fs::create_dir(&adapter).expect("adapter directory");
    fs::write(adapter.join("entry.py"), "pass\n").expect("adapter entrypoint");
    let adapter_manifest = adapter.join("runtime.yaml");
    fs::write(
        &adapter_manifest,
        "version: 1\nfilesystem: {read: [entry.py, optional.py]}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: entry.py}]}\n",
    )
    .expect("write strict adapter policy");
    let adapter_result = crate::backend::plan_command_with_adapter(
        Backend::Landlock,
        &["/bin/true".to_owned()],
        None,
        Some(&adapter_manifest),
        &std::collections::BTreeMap::new(),
    );
    let adapter_error = match adapter_result {
        Ok(_) => panic!("adapter strictness also defaults to true"),
        Err(error) => error,
    };
    assert!(adapter_error.contains("optional.py is unavailable"));

    fs::write(
        &adapter_manifest,
        format!(
            "version: 1\nstrict: false\nfilesystem: {{read: [{}, entry.py, optional.py]}}\nenvironment: {{assignments: [{{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: entry.py}}]}}\n",
            temporary.path().display()
        ),
    )
    .expect("write non-strict adapter policy");
    let adapter_plan = crate::backend::plan_command_with_adapter(
        Backend::Landlock,
        &["/bin/true".to_owned()],
        None,
        Some(&adapter_manifest),
        &std::collections::BTreeMap::new(),
    )
    .expect("non-strict adapter skips an unavailable package path");
    assert!(adapter_plan
        .runtime_roots
        .contains(&temporary.path().to_path_buf()));

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().expect("outside package");
        fs::write(outside.path().join("escape.py"), "pass\n").expect("outside file");
        std::os::unix::fs::symlink(outside.path().join("escape.py"), adapter.join("escape.py"))
            .expect("symlink adapter path outside package");
        fs::write(
            &adapter_manifest,
            "version: 1\nstrict: false\nfilesystem: {read: [entry.py, escape.py]}\n",
        )
        .expect("write symlink escape policy");
        let escaped = crate::backend::plan_command_with_adapter(
            Backend::Landlock,
            &["/bin/true".to_owned()],
            None,
            Some(&adapter_manifest),
            &std::collections::BTreeMap::new(),
        );
        let error = match escaped {
            Ok(_) => panic!("a non-strict policy must reject a symlink escape"),
            Err(error) => error,
        };
        assert!(error.contains("escapes its package"));
    }

    fs::write(
        runtime_manifest.path(),
        format!(
            "version: 1\nfilesystem: {{read: [{}]}}\n",
            missing_host_path.display()
        ),
    )
    .expect("write strict base policy");
    let strict_base_result = crate::backend::plan_command_with_adapter(
        Backend::Landlock,
        &["/bin/true".to_owned()],
        Some(runtime_manifest.path()),
        Some(&adapter_manifest),
        &std::collections::BTreeMap::new(),
    );
    let strict_base_error = match strict_base_result {
        Ok(_) => panic!("a non-strict adapter cannot weaken strict base paths"),
        Err(error) => error,
    };
    assert!(strict_base_error.contains("is unavailable"));
}

#[test]
fn sandbox_policy_filesystem_write_paths_are_resolved() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let runtime_manifest = temporary.path().join("runtime.yaml");
    let runtime_output = temporary.path().join("runtime-output");
    fs::create_dir(&runtime_output).expect("writable runtime directory");
    fs::write(
        &runtime_manifest,
        format!(
            "version: 1\nfilesystem: {{read: [/usr, /lib, /lib64], write: [{}]}}\n",
            runtime_output.display()
        ),
    )
    .expect("write runtime policy");
    let policy = runtime(Backend::Landlock, Some(&runtime_manifest))
        .expect("resolve runtime filesystem.write");
    assert!(policy.write_roots.contains(&runtime_output));
    let created = runtime_output.join("created-by-isolated-command");
    let output = run(
        Backend::Landlock,
        temporary.path(),
        temporary.path(),
        &[],
        &[],
        &[
            "/usr/bin/touch".into(),
            created.to_string_lossy().into_owned(),
        ],
        b"",
        Some(&runtime_manifest),
        false,
    )
    .expect("run command with runtime write grant");
    assert!(output.status.success());
    assert!(created.is_file());

    let adapter = temporary.path().join("adapter");
    fs::create_dir(&adapter).expect("adapter directory");
    fs::write(adapter.join("adapter.py"), "pass\n").expect("adapter file");
    let adapter_writable = adapter.join("output");
    fs::create_dir(&adapter_writable).expect("adapter writable directory");
    let adapter_manifest = adapter.join("runtime.yaml");
    fs::write(
        &adapter_manifest,
        "version: 1\nfilesystem: {read: [adapter.py], write: [output]}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: adapter.py}]}\n",
    )
    .expect("write adapter policy");
    let plan = crate::backend::plan_command_with_adapter(
        Backend::Landlock,
        &["/bin/true".to_owned()],
        None,
        Some(&adapter_manifest),
        &std::collections::BTreeMap::new(),
    )
    .expect("resolve adapter filesystem.write");
    assert!(plan.runtime.write_roots.contains(&adapter_writable));
}

#[test]
fn embedded_isolation_runtime_defaults_do_not_require_runner_checkout() {
    let mut bubblewrap_roots = None;
    let mut landlock_roots = None;
    for backend in [Backend::Bubblewrap, Backend::Landlock] {
        let configured = runtime(backend, None)
            .unwrap_or_else(|error| panic!("{backend:?} embedded runtime failed: {error}"));
        assert_eq!(configured.command_executable_root_depths, [1, 2]);
        let command_plan = crate::backend::plan_command_with_adapter(
            backend,
            &["/bin/true".to_owned()],
            None,
            None,
            &std::collections::BTreeMap::new(),
        )
        .unwrap_or_else(|error| panic!("{backend:?} shared runtime plan failed: {error}"));
        match backend {
            Backend::Bubblewrap => bubblewrap_roots = Some(command_plan.runtime_roots),
            Backend::Landlock => landlock_roots = Some(command_plan.runtime_roots),
            Backend::TempDir | Backend::None => {}
        }
        let environment = crate::backend::resolve_runtime_environment(
            backend,
            None,
            None,
            &std::collections::BTreeMap::new(),
        )
        .unwrap_or_else(|error| panic!("{backend:?} embedded environment failed: {error}"));
        assert!(environment.contains_key("PATH"));
        assert!(environment.contains_key("LANG"));
        assert_eq!(
            environment.get("OPENSSL_CONF").map(String::as_str),
            Some("/etc/ssl/openssl.cnf")
        );
    }
    let bubblewrap_roots = bubblewrap_roots.expect("Bubblewrap roots");
    let landlock_roots = landlock_roots.expect("Landlock roots");
    assert!(landlock_roots
        .iter()
        .all(|root| bubblewrap_roots.contains(root)));
    for alias in ["/lib", "/lib64", "/sbin", "/etc/resolv.conf"] {
        let path = PathBuf::from(alias);
        if path.exists() {
            assert!(bubblewrap_roots.contains(&path));
        }
    }
}

#[test]
fn isolation_runtime_override_is_loaded_without_runner_checkout() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let readable = temporary
        .path()
        .canonicalize()
        .expect("canonical temp path");
    let manifest = temporary.path().join("override.yaml");
    fs::write(
        &manifest,
        format!(
            "version: 1\nfilesystem:\n  read:\n    - {}\n",
            readable.display()
        ),
    )
    .expect("write override manifest");
    runtime(Backend::Bubblewrap, Some(&manifest))
        .expect("explicit override should not need the runner checkout");

    fs::write(&manifest, "version: 2\n").expect("write invalid override manifest");
    let error = match runtime(Backend::Bubblewrap, Some(&manifest)) {
        Ok(_) => panic!("unsupported override version must fail validation"),
        Err(error) => error,
    };
    assert!(error.contains("unsupported SandboxPolicy manifest version 2"));
}

#[test]
fn bubblewrap_runtime_skips_missing_optional_absolute_paths() {
    // The repository's shared runtime lists existing resources; this supplemental
    // test covers the external override path that declares an unavailable resource.
    let temporary = tempfile::tempdir().expect("temporary directory");
    let missing = temporary.path().join("missing-runtime-resource");
    let mut configured = runtime(Backend::Bubblewrap, None)
        .expect("shared runtime should load");
    let policy = format!(
        "version: 1\nstrict: false\nfilesystem: {{read: [{}]}}\n",
        missing.display()
    );
    super::backend::add_isolation_runtime_contents(
        &mut configured,
        Backend::Bubblewrap,
        "supplemental in-memory policy",
        policy.as_bytes(),
        Some(temporary.path()),
    )
    .expect("missing optional resource should be skipped");
    assert!(!configured.roots.contains(&missing));
}

#[test]
fn bubblewrap_runtime_preserves_literal_argument_overrides() {
    // The shared dataset runtime uses an environment expression; literal args
    // are supported for maintained external runtime overrides.
    let arguments = vec!["--die-with-parent".to_owned()];
    assert_eq!(
        crate::backend::expand_bubblewrap_args(&arguments),
        arguments
    );
}

#[test]
fn backends_without_runtime_manifests_do_not_require_runner_checkout() {
    for backend in [Backend::None, Backend::TempDir] {
        runtime(backend, None)
            .unwrap_or_else(|error| panic!("{backend:?} runtime unexpectedly failed: {error}"));
    }
}

fn fixture_fd() -> libc::c_long {
    let path = std::ffi::CString::new("/dev/null").unwrap_or_default();
    unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) as libc::c_long }
}

#[test]
fn contract_commands_get_unique_temporary_directories_cleaned_after_exit() {
    let root = tempfile::tempdir().expect("contract root");
    let report = root.path().join("temporary-environment.txt");
    let script = "printf '%s\\n%s\\n%s\\n' \"$TMPDIR\" \"$TMP\" \"$TEMP\" > \"$1\"; : > \"$TMPDIR/contract-marker\"";
    let command = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        script.to_string(),
        "contract-command".to_string(),
        report.to_string_lossy().into_owned(),
    ];
    let mut supported = vec![Backend::None, Backend::TempDir];
    if crate::backend::probe_bubblewrap(None).is_ok() {
        supported.push(Backend::Bubblewrap);
    }
    if crate::backend::probe_landlock(None).is_ok() {
        supported.push(Backend::Landlock);
    }

    let mut observed_host_dirs = Vec::new();
    for backend in supported {
        let output = run(
            backend,
            root.path(),
            root.path(),
            &[],
            &[".".to_string()],
            &command,
            b"",
            None,
            false,
        )
        .unwrap_or_else(|error| panic!("{backend:?} command failed: {error}"));
        assert!(
            output.status.success(),
            "{backend:?} command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let paths = fs::read_to_string(&report).expect("temporary env report");
        let paths = paths.lines().collect::<Vec<_>>();
        assert_eq!(paths.len(), 3);
        assert!(paths.iter().all(|path| *path == paths[0]));
        if backend != Backend::Bubblewrap {
            assert!(PathBuf::from(paths[0]).starts_with(std::env::temp_dir()));
            assert!(
                !PathBuf::from(paths[0]).exists(),
                "{backend:?} tempdir remains after command exit"
            );
            observed_host_dirs.push(paths[0].to_owned());
        } else {
            assert_eq!(paths[0], "/tmp/open-contract-command-tmp");
        }
    }
    let host_dir_count = observed_host_dirs.len();
    observed_host_dirs.sort();
    observed_host_dirs.dedup();
    assert_eq!(
        observed_host_dirs.len(),
        host_dir_count,
        "each command gets a distinct tempdir"
    );
}

#[test]
fn command_temporary_directory_is_removed_after_nonzero_exit() {
    let root = tempfile::tempdir().expect("contract root");
    let report = root.path().join("temporary-environment.txt");
    let command = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "printf '%s' \"$TMPDIR\" > \"$1\"; touch \"$TMPDIR/contract-marker\"; exit 13".to_string(),
        "contract-command".to_string(),
        report.to_string_lossy().into_owned(),
    ];
    let output = run(
        Backend::None,
        root.path(),
        root.path(),
        &[],
        &[],
        &command,
        b"",
        None,
        false,
    )
    .expect("nonzero status is still returned as command output");
    assert_eq!(output.status.code(), Some(13));
    let tmpdir = fs::read_to_string(report).expect("temporary path report");
    assert!(!PathBuf::from(tmpdir).exists());
}

#[test]
// Dataset cases cannot inject an OS-level failure while opening a Landlock
// rule path. This checks that both the injected open error and a missing path
// are returned as actionable errors.
fn landlock_rule_path_open_errors_are_reported() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let error = landlock_rules_with_open(&[(directory.path().to_path_buf(), false)], &mut |_| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "fixture denied",
        ))
    })
    .expect_err("injected path-open failure must propagate");
    assert!(error.contains("cannot open Landlock rule path"));
    assert!(error.contains("fixture denied"));

    let missing = directory.path().join("does-not-exist");
    assert!(open_landlock_rule_path(&missing).is_err());
}

#[test]
// Dataset inputs cannot force individual Landlock syscalls to fail
// deterministically. This checks error propagation from ABI query, ruleset
// creation, and adding a path rule.
fn landlock_ruleset_reports_abi_creation_and_path_rule_failures() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let rules = landlock_rules(&[(directory.path().to_path_buf(), false)])
        .expect("real rule paths should be openable");

    let abi_error = create_landlock_ruleset_with(&rules, &mut |call| match call {
        LandlockCall::QueryAbi => 0,
        _ => 0,
    });
    assert!(abi_error.is_err());

    let create_error = create_landlock_ruleset_with(&rules, &mut |call| match call {
        LandlockCall::QueryAbi => 3,
        LandlockCall::CreateRuleset(_) => -1,
        LandlockCall::AddPathRule(_, _) => 0,
    });
    assert!(create_error.is_err());

    let add_error = create_landlock_ruleset_with(&rules, &mut |call| match call {
        LandlockCall::QueryAbi => 3,
        LandlockCall::CreateRuleset(_) => fixture_fd(),
        LandlockCall::AddPathRule(_, _) => -1,
    });
    assert!(add_error.is_err());
}

#[test]
// Dataset cases cannot reliably control kernel ABI support or syscall results.
// This checks successful ruleset installation plus failures from setting
// no_new_privs and restricting the calling thread.
fn landlock_ruleset_and_restriction_success_paths_are_handled() {
    exercise_landlock_installation_paths().expect("Landlock installation scenarios");
}

pub(crate) fn exercise_landlock_installation_paths() -> Result<(), String> {
    let directory = tempfile::tempdir().expect("temporary directory");
    let nul_path = std::path::Path::new("/invalid\0landlock-path");
    assert!(open_landlock_rule_path(nul_path).is_err());
    let missing = directory.path().join("missing-rule-path");
    assert!(landlock_rules(&[(missing, false)]).is_err());
    let duplicate_rules = landlock_rules_with_open(
        &[
            (directory.path().to_path_buf(), false),
            (directory.path().to_path_buf(), true),
        ],
        &mut |_| {
            let fd = fixture_fd();
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) })
        },
    )
    .map_err(|error| error.to_string())?;
    assert!(!duplicate_rules.is_empty());

    let rules = landlock_rules(&[(directory.path().to_path_buf(), false)])
        .expect("real rule paths should be openable");

    for abi in [1, 2] {
        let ruleset = create_landlock_ruleset_with(&rules, &mut |call| match call {
            LandlockCall::QueryAbi => abi,
            LandlockCall::CreateRuleset(_) => fixture_fd(),
            LandlockCall::AddPathRule(_, _) => 0,
        })
        .expect("supported Landlock ABI should create a ruleset");
        drop(ruleset);
    }

    assert!(runtime_command_roots_for_executable(std::path::Path::new(""), &[1, 2]).is_empty());
    let ruleset = create_landlock_ruleset_with(&rules, &mut |call| match call {
        LandlockCall::QueryAbi => 3,
        LandlockCall::CreateRuleset(_) => fixture_fd(),
        LandlockCall::AddPathRule(_, _) => 0,
    })
    .expect("injected kernel calls should create a ruleset");
    assert!(install_landlock_with(&ruleset, &mut || 0, &mut |_| 0).is_ok());
    assert!(install_landlock_with(&ruleset, &mut || -1, &mut |_| 0).is_err());
    assert!(install_landlock_with(&ruleset, &mut || 0, &mut |_| -1).is_err());

    let real_ruleset = create_landlock_ruleset(&rules).map_err(|error| error.to_string())?;
    let result = std::thread::spawn(move || install_landlock(&real_ruleset))
        .join()
        .map_err(|_| "Landlock probe thread panicked".to_string())?;
    if let Err(error) = result {
        assert!(matches!(
            error.kind(),
            io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied
        ));
    }
    Ok(())
}

pub(crate) fn exercise_backend_error_paths() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|error| error.to_string())?;
    let outside = tempfile::tempdir().map_err(|error| error.to_string())?;
    let command = vec!["/bin/true".to_string()];

    for backend in [Backend::None, Backend::Landlock] {
        let error = run(
            backend,
            root.path(),
            outside.path(),
            &[],
            &[],
            &command,
            b"",
            None,
            false,
        )
        .expect_err("outside command working directory must be rejected");
        assert!(error.contains("inside the staged contract tree"));
    }

    let launcher_dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let launcher = launcher_dir.path().join("bwrap");
    fs::write(&launcher, "#!/bin/sh\nexit 0\n").map_err(|error| error.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    let previous_path = std::env::var_os("PATH");
    std::env::set_var("PATH", launcher_dir.path());
    let bubblewrap_error = run(
        Backend::Bubblewrap,
        root.path(),
        outside.path(),
        &[],
        &[],
        &command,
        b"",
        None,
        false,
    )
    .expect_err("outside Bubblewrap working directory must be rejected");
    if let Some(path) = previous_path {
        std::env::set_var("PATH", path);
    } else {
        std::env::remove_var("PATH");
    }
    assert!(bubblewrap_error.contains("inside the staged contract tree"));

    let stdin_error = {
        let mut child = Command::new("/bin/true");
        child.stdin(Stdio::null());
        collect_output(&mut child, b"").expect_err("non-piped stdin must be rejected")
    };
    assert!(stdin_error.contains("command stdin unavailable"));

    let wait_error = {
        let mut child = Command::new("/bin/true");
        child.stdin(Stdio::piped());
        let mut wait = |mut child: std::process::Child| {
            let _ = child.wait();
            Err(std::io::Error::other("injected wait failure"))
        };
        collect_output_with_wait(&mut child, b"", &mut wait)
            .expect_err("injected wait failure must propagate")
    };
    assert!(wait_error.contains("injected wait failure"));

    runtime(Backend::None, None).expect("none backend does not use runtime manifests");

    let ruleset_fd = fixture_fd();
    if ruleset_fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let ruleset = unsafe { std::os::fd::OwnedFd::from_raw_fd(ruleset_fd as i32) };
    let mut pre_exec = landlock_pre_exec(ruleset, |_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "injected pre-exec installation failure",
        ))
    });
    assert!(pre_exec().is_err());
    Ok(())
}

#[test]
// Dataset cases do not control the host executable's location. This checks
// that an executable outside the standard system roots contributes its parent
// directory to the runtime access roots.
fn executable_paths_outside_system_roots_are_added() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let executable = directory.path().join("contract-command");
    fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("write command fixture");
    let mut permissions = fs::metadata(&executable)
        .expect("read command fixture metadata")
        .permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o755);
    fs::set_permissions(&executable, permissions).expect("make fixture executable");

    let roots = runtime_command_roots_for_executable(&executable, &[1, 2]);
    assert!(roots.contains(&PathBuf::from(directory.path())));
}

#[test]
#[cfg(unix)]
fn configured_executable_root_ancestors_include_symlink_targets() {
    let runtime_prefix = tempfile::tempdir().expect("runtime prefix");
    let runtime_bin = runtime_prefix.path().join("bin");
    fs::create_dir(&runtime_bin).expect("create runtime bin directory");

    let executable_prefix = tempfile::tempdir().expect("executable prefix");
    let executable_bin = executable_prefix.path().join("bin");
    fs::create_dir(&executable_bin).expect("create executable bin directory");
    let target = executable_bin.join("contract-command");
    fs::write(&target, "runtime payload").expect("write executable target");

    let executable = runtime_bin.join("contract-command");
    std::os::unix::fs::symlink(&target, &executable).expect("link executable into runtime bin");

    let roots = runtime_command_roots_for_executable(&executable, &[1, 2]);
    for root in [
        runtime_bin,
        runtime_prefix.path().to_path_buf(),
        executable_bin,
        executable_prefix.path().to_path_buf(),
    ] {
        assert!(
            roots.contains(&root),
            "missing runtime root {}",
            root.display()
        );
    }
}

#[test]
fn system_bin_paths_do_not_add_the_filesystem_root() {
    let roots = runtime_command_roots_for_executable(std::path::Path::new("/bin/sh"), &[1, 2]);
    assert!(!roots.contains(&PathBuf::from("/")));
}

#[test]
fn executable_root_path_does_not_produce_runtime_roots() {
    let roots = runtime_command_roots_for_executable(std::path::Path::new("/"), &[1]);
    assert!(roots.is_empty());
}
