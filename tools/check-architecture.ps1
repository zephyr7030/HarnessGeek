param(
    [string]$RepositoryRoot
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = if ([string]::IsNullOrWhiteSpace($RepositoryRoot)) {
    Split-Path $PSScriptRoot -Parent
} else {
    [IO.Path]::GetFullPath($RepositoryRoot)
}
Set-Location $root

function Fail([string]$Message) { throw "ARCHITECTURE_CHECK_FAILED: $Message" }
function Require-File([string]$RelativePath) {
    $path = Join-Path $root $RelativePath
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { Fail "missing architecture owner: $RelativePath" }
    return $path
}
function Read-Source([string]$RelativePath) {
    return Get-Content -LiteralPath (Require-File $RelativePath) -Raw -Encoding UTF8
}
function Reject-Pattern([string]$Text, [string]$Pattern, [string]$Message) {
    if ($Text -match $Pattern) { Fail $Message }
}
function Require-Pattern([string]$Text, [string]$Pattern, [string]$Message) {
    if ($Text -notmatch $Pattern) { Fail $Message }
}

# Kotlin dependency direction: the shared UI library never reaches into the App.
$uiCommon = Join-Path $root 'ui-common/src/main/java'
if (Test-Path -LiteralPath $uiCommon -PathType Container) {
    foreach ($file in Get-ChildItem -LiteralPath $uiCommon -Recurse -File -Filter '*.kt') {
        if ((Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8).Contains('com.harnessgeek.app')) {
            Fail "illegal Kotlin dependency: $($file.FullName) -> com.harnessgeek.app"
        }
    }
}

# Rust crates remain inside the approved dependency DAG.
$allowedCrates = @('agent', 'app_native', 'contract', 'daemon', 'domain', 'persistence', 'runtime', 'supervisor')
$allowedEdges = @{
    contract=@()
    domain=@('contract')
    runtime=@('contract', 'domain')
    persistence=@('contract', 'domain', 'runtime')
    agent=@('contract', 'domain', 'runtime', 'persistence')
    app_native=@('persistence')
    daemon=@('contract', 'domain', 'runtime', 'persistence', 'agent')
    supervisor=@('contract', 'domain', 'persistence')
}
$cratesRoot = Join-Path $root 'rust/crates'
$actual = @(Get-ChildItem -LiteralPath $cratesRoot -Directory | ForEach-Object Name)
foreach ($crate in $actual) {
    if ($allowedCrates -notcontains $crate) { Fail "unexpected Rust product crate: $crate" }
    $toml = Join-Path $cratesRoot "$crate/Cargo.toml"
    if (-not (Test-Path -LiteralPath $toml -PathType Leaf)) { Fail "Rust crate lacks Cargo.toml: $crate" }
    $text = Get-Content -LiteralPath $toml -Raw -Encoding UTF8
    foreach ($other in $allowedCrates) {
        if ($other -eq $crate) { continue }
        if ($text -match "(?m)^\s*$([regex]::Escape($other))\s*(?:\.workspace\s*=\s*true|=\s*\{[^}\r\n]*\bpath\s*=)" -and $allowedEdges[$crate] -notcontains $other) {
            Fail "illegal Rust edge: $crate -> $other"
        }
    }
}
$rustSources = @(Get-ChildItem -LiteralPath $cratesRoot -Recurse -File -Filter '*.rs' | Where-Object { $_.FullName -match '[\\/]src[\\/]' })
function Single-Owner([string]$Pattern, [string]$OwnerPath, [string]$Message) {
    $owners = @($rustSources | Where-Object { (Get-Content -LiteralPath $_.FullName -Raw -Encoding UTF8) -match $Pattern })
    if ($owners.Count -ne 1 -or $owners[0].FullName -ne (Join-Path $root $OwnerPath)) { Fail $Message }
}

# Runtime Core routes no tool itself; one thin public ingress and one closed execution facade.
$core = Read-Source 'rust/crates/runtime/src/core.rs'
Reject-Pattern $core '\b(?:FilesystemCall|CommandCall|NetworkCall|VisualCall|AndroidCall)\b' 'Runtime Core imports a mother-tool call type'
Reject-Pattern $core '\bhandle_(?:filesystem|command|network|visual|android)_public\b' 'Runtime Core owns mother-tool routing'
Reject-Pattern $core '\bPublicPayload::(?:Filesystem|Command|Network|Visual|Android)\b' 'Runtime Core matches a mother-tool payload'
Reject-Pattern $core '\bpub\s+(?:async\s+)?fn\s+submit_public\b' 'Runtime Core owns public ingress'
$ports = Read-Source 'rust/crates/runtime/src/ports.rs'
Reject-Pattern $ports '\bfn\s+(?:filesystem|command|network|visual|android)_preflight\b' 'generic ExecutionPort exposes feature preflight'
Require-Pattern (Read-Source 'rust/crates/runtime/src/ingress.rs') '\bpub\s+(?:async\s+)?fn\s+submit_public\b' 'thin public ingress is missing'
Require-Pattern (Read-Source 'rust/crates/runtime/src/execution.rs') '\b(?:struct|enum)\s+\w*CompositeExecution\w*\b' 'closed composite execution facade is missing'

# Guard recovery has one shared owner, consumed by the daemon without a host-local plan.
Single-Owner '\bstruct\s+GuardRecoveryPlan\b' 'rust/crates/persistence/src/recovery.rs' 'GuardRecoveryPlan must have exactly one persistence recovery owner'
Single-Owner '\bstruct\s+CleanGuardRecord\b' 'rust/crates/persistence/src/recovery.rs' 'CleanGuardRecord must have exactly one persistence recovery owner'
foreach ($file in Get-ChildItem -LiteralPath (Join-Path $root 'rust/crates/daemon/src') -Recurse -File -Filter '*.rs') {
    $text = Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8
    Reject-Pattern $text '\bMagiskRecoveryPlan\b' 'the daemon owns a host-local recovery plan'
    Reject-Pattern $text '\bprior_runtime_instance_ids\b' 'the daemon owns prior-instance selection'
}
Require-Pattern (Read-Source 'rust/crates/daemon/src/magisk_guard_recovery.rs') '\bGuardRecoveryPlan\b' 'the daemon guard adapter does not consume shared recovery'

# Filesystem semantics live in their own module, not in the vertical probe.
Reject-Pattern (Read-Source 'rust/crates/runtime/src/vertical.rs') '\b(?:FilesystemCall|FilesystemInspect\w*|inspect_app_path|inspect_directory|map_fs_error)\b|filesystem\.inspect' 'proof-only filesystem implementation remains in Runtime vertical'
Require-Pattern (Read-Source 'rust/crates/runtime/src/filesystem.rs') '\bfilesystem_executor_request\b' 'filesystem route admission owner is missing'

# One shared Command handler in Runtime; the daemon is its only host surface and runs only as root.
$commandPath = 'rust/crates/runtime/src/command.rs'
$command = Read-Source $commandPath
Require-Pattern $command '\btrait\s+CommandProcessPort\b' 'shared Command process port is missing from Runtime'
Require-Pattern $command '\bfn\s+command_executor_request\b' 'shared Command handler is missing from Runtime'
Require-Pattern $command '\bfn\s+android_command_failure\b' 'shared Command failure classifier is missing'
Require-Pattern $command '\bfn\s+decode_android_command_settlement\b' 'shared Command settlement decoder is missing'
Single-Owner '\btrait\s+CommandProcessPort\b' $commandPath 'the shared Command process port must have exactly one Runtime owner'
Single-Owner '\bfn\s+command_settlement_bound_bytes\b' $commandPath 'the Command settlement bound must have exactly one Runtime owner'
Single-Owner '\bimpl\s+CommandProcessPort\s+for\b' 'rust/crates/daemon/src/command.rs' 'the daemon must be the only Command host surface'
Reject-Pattern (Read-Source 'rust/crates/contract/src/common.rs') '\bCLEANUP_UNVERIFIED\b' 'the closed error-code catalog gained an unverified-cleanup member'
$daemonCommand = Read-Source 'rust/crates/daemon/src/command.rs'
Require-Pattern $daemonCommand '\bvalidate_command_process_request\(\s*&request,\s*RunAs::Root\s*\)' 'the daemon admits an identity other than root'
Require-Pattern (Read-Source 'rust/crates/daemon/src/magisk_host.rs') '\bguard_path\(module_root\)' 'the daemon does not bind its own root guard'
Reject-Pattern $daemonCommand '\b(?:setuid|setgid|setresuid)\b' 'the daemon impersonates another identity'

Write-Output 'Architecture checks OK'
