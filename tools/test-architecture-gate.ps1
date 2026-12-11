$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path $PSScriptRoot -Parent
$checker = Join-Path $PSScriptRoot 'check-architecture.ps1'
$tmpParent = [IO.Path]::GetFullPath((Join-Path $root 'build/tmp'))
$fixture = [IO.Path]::GetFullPath((Join-Path $tmpParent ("architecture-gate-" + [guid]::NewGuid().ToString('N'))))
$newline = [Environment]::NewLine
$script:assertions = 0

function Write-Fixture([string]$RelativePath, [string]$Content) {
    $path = Join-Path $fixture $RelativePath
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path)) | Out-Null
    [IO.File]::WriteAllText($path, $Content, [Text.UTF8Encoding]::new($false))
}

function Assert-Rejected([scriptblock]$Mutation, [scriptblock]$Restore, [string]$Reason) {
    & $Mutation
    try {
        $message = ''
        try { & $checker -RepositoryRoot $fixture | Out-Null } catch { $message = $_.Exception.Message }
        if (-not $message.Contains($Reason)) {
            throw "ARCHITECTURE_GATE_TEST_FAILED: expected $Reason, received $message"
        }
        $script:assertions++
    } finally {
        & $Restore
    }
}

try {
    Write-Fixture 'rust/Cargo.toml' @'
[workspace]
resolver = "3"
members = ["crates/*"]
'@
    $rootManifest = @{}
    foreach ($crate in @('common', 'supervisor', 'daemon')) {
        $rootManifest[$crate] = "[package]", "name = '$crate'", "version = '0.0.0'", "[dependencies]" -join $newline
        Write-Fixture "rust/crates/$crate/Cargo.toml" $rootManifest[$crate]
        Write-Fixture "rust/crates/$crate/src/lib.rs" ''
    }
    foreach ($module in @('host', 'agent', 'tools', 'platform')) {
        Write-Fixture "rust/crates/daemon/src/$module/mod.rs" "// $module"
    }
    Write-Fixture 'ui-common/src/main/java/Shared.kt' 'import com.harnessgeek.ui.client.RuntimeConnection'

    & $checker -RepositoryRoot $fixture | Out-Null
    $script:assertions++

    Assert-Rejected {
        $badEdge = "renamed = { package = 'daemon', path = '../daemon' }"
        Write-Fixture 'rust/crates/supervisor/Cargo.toml' ($rootManifest['supervisor'] + $newline + $badEdge)
    } {
        Write-Fixture 'rust/crates/supervisor/Cargo.toml' $rootManifest['supervisor']
    } 'illegal Rust edge: supervisor -> daemon'

    Assert-Rejected {
        Write-Fixture 'rust/crates/common/Cargo.toml' ($rootManifest['common'] + $newline + "serde = '1'")
    } {
        Write-Fixture 'rust/crates/common/Cargo.toml' $rootManifest['common']
    } 'common third-party dependency: serde'

    Assert-Rejected {
        Write-Fixture 'ui-common/src/main/java/Shared.kt' 'import com.harnessgeek.app.DaemonConnection'
    } {
        Write-Fixture 'ui-common/src/main/java/Shared.kt' 'import com.harnessgeek.ui.client.RuntimeConnection'
    } 'illegal Kotlin dependency'

    Assert-Rejected {
        Write-Fixture 'rust/crates/daemon/src/agent/mod.rs' 'fn call() { crate::host::start() }'
    } {
        Write-Fixture 'rust/crates/daemon/src/agent/mod.rs' '// agent'
    } 'illegal daemon module edge: agent -> host'

    Assert-Rejected {
        Write-Fixture 'rust/crates/daemon/src/platform/mod.rs' 'use crate::{error::{ErrorCode, ToolError}, tools::{self, schema}};'
    } {
        Write-Fixture 'rust/crates/daemon/src/platform/mod.rs' '// platform'
    } 'illegal daemon module edge: platform -> tools'
    Assert-Rejected {
        Write-Fixture 'rust/crates/runtime/Cargo.toml' $rootManifest['common']
    } {
        Remove-Item -LiteralPath (Join-Path $fixture 'rust/crates/runtime/Cargo.toml')
    } 'unexpected Rust product crate: runtime'
} finally {
    $resolved = [IO.Path]::GetFullPath($fixture)
    if ($resolved.StartsWith($tmpParent + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $resolved)) {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}

Write-Output "ARCHITECTURE_GATE_ASSERTIONS=$script:assertions"
