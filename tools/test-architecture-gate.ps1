$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path $PSScriptRoot -Parent
$checker = Join-Path $PSScriptRoot 'check-architecture.ps1'
$tmpParent = [IO.Path]::GetFullPath((Join-Path $root 'build/tmp'))
$fixture = [IO.Path]::GetFullPath((Join-Path $tmpParent ("architecture-gate-" + [guid]::NewGuid().ToString('N'))))
$script:assertions = 0

function Assert-True([bool]$Condition, [string]$Message) {
    $script:assertions++
    if (-not $Condition) { throw "ARCHITECTURE_GATE_TEST_FAILED: $Message" }
}

function Write-Fixture([string]$RelativePath, [string]$Content) {
    $path = Join-Path $fixture $RelativePath
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path)) | Out-Null
    [IO.File]::WriteAllText($path, $Content, [Text.UTF8Encoding]::new($false))
}

function Invoke-Gate {
    try { & $checker -RepositoryRoot $fixture | Out-Null }
    finally { Set-Location $root }
}

function Assert-Rejected([scriptblock]$Mutation, [scriptblock]$Restore, [string]$Message) {
    & $Mutation
    $rejected = $false
    try { Invoke-Gate } catch { $rejected = $true }
    try { Assert-True $rejected $Message } finally { & $Restore }
}

[IO.Directory]::CreateDirectory($fixture) | Out-Null
try {
    foreach ($crate in @('runtime', 'persistence', 'app_native', 'daemon', 'contract')) {
        Write-Fixture "rust/crates/$crate/Cargo.toml" "[package]`nname = `"$crate`"`nversion = `"0.0.0`"`n"
    }
    $commandRuntime = 'pub trait CommandProcessPort {} fn command_executor_request() {} fn android_command_failure() {} fn decode_android_command_settlement() {} fn command_settlement_bound_bytes() {}'
    $daemonCommand = 'impl CommandProcessPort for MagiskCommandSurface {} fn admit() { validate_command_process_request(&request, RunAs::Root) }'
    Write-Fixture 'rust/crates/runtime/src/core.rs' 'pub struct RuntimeCore;'
    Write-Fixture 'rust/crates/runtime/src/ports.rs' 'pub trait ExecutionPort { fn claim_and_start(&self); fn cancel(&self); }'
    Write-Fixture 'rust/crates/runtime/src/ingress.rs' 'pub fn submit_public() {}'
    Write-Fixture 'rust/crates/runtime/src/execution.rs' 'pub struct CompositeExecutionSurface;'
    Write-Fixture 'rust/crates/runtime/src/vertical.rs' 'pub fn runtime_vertical_probe() {}'
    Write-Fixture 'rust/crates/runtime/src/filesystem.rs' 'pub fn filesystem_executor_request() {}'
    Write-Fixture 'rust/crates/runtime/src/command.rs' $commandRuntime
    Write-Fixture 'rust/crates/persistence/src/recovery.rs' 'pub struct GuardRecoveryPlan; pub struct CleanGuardRecord;'
    Write-Fixture 'rust/crates/contract/src/common.rs' 'pub enum ErrorCode { InternalError }'
    Write-Fixture 'rust/crates/daemon/src/magisk_guard_recovery.rs' 'use persistence::recovery::GuardRecoveryPlan;'
    Write-Fixture 'rust/crates/daemon/src/magisk_host.rs' 'fn bind() { guard_path(module_root) }'
    Write-Fixture 'rust/crates/daemon/src/command.rs' $daemonCommand
    Write-Fixture 'rust/crates/daemon/src/process.rs' 'mod magisk_host;'
    Write-Fixture 'ui-common/src/main/java/com/harnessgeek/ui/Shared.kt' 'import com.harnessgeek.ui.client.RuntimeConnection'

    Invoke-Gate
    Assert-True $true 'conforming fixture was rejected'

    Assert-Rejected {
        Write-Fixture 'rust/crates/runtime/src/core.rs' 'pub fn handle_filesystem_public() {}'
    } {
        Write-Fixture 'rust/crates/runtime/src/core.rs' 'pub struct RuntimeCore;'
    } 'Core mother-tool routing was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/runtime/src/ports.rs' 'pub trait ExecutionPort { fn filesystem_preflight(&self); }'
    } {
        Write-Fixture 'rust/crates/runtime/src/ports.rs' 'pub trait ExecutionPort { fn claim_and_start(&self); fn cancel(&self); }'
    } 'generic-port feature preflight was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/daemon/src/other.rs' 'pub struct GuardRecoveryPlan;'
    } {
        Remove-Item -LiteralPath (Join-Path $fixture 'rust/crates/daemon/src/other.rs') -Force
    } 'duplicate GuardRecoveryPlan owner was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/daemon/src/process.rs' 'struct MagiskRecoveryPlan;'
    } {
        Write-Fixture 'rust/crates/daemon/src/process.rs' 'mod magisk_host;'
    } 'host-local recovery plan was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/runtime/src/vertical.rs' 'fn inspect_app_path() {}'
    } {
        Write-Fixture 'rust/crates/runtime/src/vertical.rs' 'pub fn runtime_vertical_probe() {}'
    } 'proof-only filesystem vertical was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/app_native/src/command.rs' 'impl CommandProcessPort for AppSurface {}'
    } {
        Remove-Item -LiteralPath (Join-Path $fixture 'rust/crates/app_native/src/command.rs') -Force
    } 'a second Command host surface was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/daemon/src/command.rs' $daemonCommand.Replace('RunAs::Root', 'RunAs::Shell')
    } {
        Write-Fixture 'rust/crates/daemon/src/command.rs' $daemonCommand
    } 'a non-root daemon identity was accepted'

    Assert-Rejected {
        Write-Fixture 'rust/crates/app_native/Cargo.toml' "[package]`nname = `"app_native`"`n[dependencies]`nruntime = { path = `"../runtime`" }`n"
    } {
        Write-Fixture 'rust/crates/app_native/Cargo.toml' "[package]`nname = `"app_native`"`nversion = `"0.0.0`"`n"
    } 'app_native depending on runtime was accepted'

    Assert-Rejected {
        Write-Fixture 'ui-common/src/main/java/com/harnessgeek/ui/Shared.kt' 'import com.harnessgeek.app.DaemonConnection'
    } {
        Write-Fixture 'ui-common/src/main/java/com/harnessgeek/ui/Shared.kt' 'import com.harnessgeek.ui.client.RuntimeConnection'
    } 'shared UI depending on the App was accepted'
} finally {
    $resolved = [IO.Path]::GetFullPath($fixture)
    if ($resolved.StartsWith($tmpParent + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $resolved)) {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}

Write-Output "ARCHITECTURE_GATE_ASSERTIONS=$script:assertions"
