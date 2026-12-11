param([string]$RepositoryRoot)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = if ([string]::IsNullOrWhiteSpace($RepositoryRoot)) {
    Split-Path $PSScriptRoot -Parent
} else {
    [IO.Path]::GetFullPath($RepositoryRoot)
}

function Fail([string]$Message) { throw "ARCHITECTURE_CHECK_FAILED: $Message" }

$uiCommon = Join-Path $root 'ui-common/src/main/java'
if (Test-Path -LiteralPath $uiCommon -PathType Container) {
    foreach ($file in Get-ChildItem -LiteralPath $uiCommon -Recurse -File -Filter '*.kt') {
        if ((Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8).Contains('com.harnessgeek.app')) {
            Fail "illegal Kotlin dependency: $($file.FullName) -> com.harnessgeek.app"
        }
    }
}

$edges = @{
    common = @()
    supervisor = @('common')
    daemon = @('common')
}
$cratesRoot = Join-Path $root 'rust/crates'
foreach ($directory in Get-ChildItem -LiteralPath $cratesRoot -Directory) {
    if (-not $edges.ContainsKey($directory.Name)) {
        Fail "unexpected Rust product crate: $($directory.Name)"
    }
}

$manifest = Join-Path $root 'rust/Cargo.toml'
$result = & cargo metadata --offline --no-deps --format-version 1 --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { Fail 'Cargo could not read the workspace' }
$packages = ($result | ConvertFrom-Json).packages
foreach ($required in @('common', 'daemon', 'supervisor')) {
    if ($packages.name -notcontains $required) { Fail "missing Rust product crate: $required" }
}

foreach ($package in $packages) {
    $name = $package.name
    if (-not $edges.ContainsKey($name)) { Fail "unexpected Rust product crate: $name" }
    foreach ($dependency in $package.dependencies) {
        $path = $dependency.PSObject.Properties['path']
        if ($null -ne $path -and $null -ne $path.Value) {
            if ($edges[$name] -notcontains $dependency.name) {
                Fail "illegal Rust edge: $name -> $($dependency.name)"
            }
        } elseif ($name -eq 'common' -and $dependency.name -ne 'libc') {
            Fail "common third-party dependency: $($dependency.name)"
        } elseif ($name -eq 'supervisor' -and $dependency.name -notin @('chrono', 'libc')) {
            Fail "supervisor third-party dependency: $($dependency.name)"
        }
    }
}

$daemonModules = @{
    host = @('agent', 'tools', 'platform')
    agent = @('tools')
    tools = @('platform')
    platform = @()
}
# Check both qualified paths and crate::{...} imports, including nested import groups.
$modulePath = '\b(?:crate|daemon)\s*::\s*(?:(?<module>host|agent|tools|platform)\b|\{(?<group>(?:(?>[^{}]+)|\{(?<depth>)|\}(?<-depth>))*(?(depth)(?!)))\})'
$daemonSource = Join-Path $cratesRoot 'daemon/src'
foreach ($from in $daemonModules.Keys) {
    $directory = Join-Path $daemonSource $from
    if (-not (Test-Path -LiteralPath $directory -PathType Container)) {
        Fail "missing daemon module: $from"
    }
    foreach ($file in Get-ChildItem -LiteralPath $directory -Recurse -File -Filter '*.rs') {
        $source = Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8
        foreach ($reference in [regex]::Matches($source, $modulePath)) {
            $group = $reference.Groups['group'].Value
            while ($group.Contains('{')) { $group = $group -replace '\{[^{}]*\}', '' }
            $targets = @($reference.Groups['module'].Value) + @(
                [regex]::Matches($group, '(?:^|,)\s*(host|agent|tools|platform)\b') |
                    ForEach-Object { $_.Groups[1].Value }
            )
            foreach ($target in $targets) {
                if ($target -and $target -ne $from -and $target -notin $daemonModules[$from]) {
                    Fail "illegal daemon module edge: $from -> $target in $($file.FullName)"
                }
            }
        }
    }
}

Write-Output 'Architecture checks OK'
