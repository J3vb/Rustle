#Requires -Version 7.0
# Run each version on its own disposable Windows runner. The 0.1 and 0.2 CLIs scope
# files to RUSTLE_HOME but use one shared Windows Credential Manager slot.
param(
    [Parameter(Mandatory)]
    [ValidateSet('0.1.0', '0.2.0', '0.3.0', '0.4.0')]
    [string] $Version
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not $IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or
    $env:RUSTLE_RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows' -or
    -not $env:RUNNER_TEMP -or -not [IO.Path]::IsPathFullyQualified($env:RUNNER_TEMP) -or $env:RUSTLE_HOME) {
    throw 'This test requires a fresh GitHub-hosted Windows runner with no RUSTLE_HOME.'
}

$commits = @{
    '0.1.0' = 'cedf1182813d7df5be71e7933915ab3959bd9b59'
    '0.2.0' = 'fcafb4a5c721c904ef22e773b7258804fe01cfc9'
    '0.3.0' = '3f6785a13fa124e94c1cb9e2703d2320124c806a'
    '0.4.0' = '66519627ed13427cabd7e7ee95a38c1c088da525'
}
$root = Split-Path -Parent $PSScriptRoot
$historical = Join-Path $root 'historical'
$revision = git -C $historical rev-parse --verify HEAD
if ($LASTEXITCODE -ne 0 -or $revision -ne $commits[$Version]) {
    throw "Expected the pinned Rustle $Version checkout in $historical."
}
git -C $historical diff --quiet HEAD --
if ($LASTEXITCODE -ne 0) { throw 'The historical checkout has local edits.' }
$old = (Get-Item -LiteralPath (Join-Path $historical 'target/debug/rustle-cli.exe')).FullName
$current = (Get-Item -LiteralPath (Join-Path $root 'target/debug/rustle-cli.exe')).FullName

function Get-RustleCredentialNames {
    # cmdkey lists target names only. Keep the listing out of the workflow log.
    $entries = @(& "$env:SystemRoot\System32\cmdkey.exe" /list)
    if ($LASTEXITCODE -ne 0) { throw 'Could not check Windows Credential Manager.' }
    return (($entries -match 'rustle') -join [Environment]::NewLine)
}

function Invoke-RustleCli([string] $Executable, [string[]] $Arguments) {
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Executable $Arguments exited with $LASTEXITCODE." }
}

function Get-RustleSnapshot([string] $Executable) {
    $accounts = @(Invoke-RustleCli $Executable @('accounts', 'list'))
    if ($accounts.Count -ne 1 -or $accounts[0] -cnotmatch '<demo@rustle\.local>') {
        throw 'Expected one demo account.'
    }

    # The tagged FakeBackend fixtures have the same five folders and 68 messages.
    $expected = @{ INBOX = 62; Sent = 5; 'Projects/Rustle' = 1; Drafts = 0; Trash = 0 }
    $folders = @(Invoke-RustleCli $Executable @('folders'))
    if ($folders.Count -ne (1 + $expected.Count)) { throw 'Unexpected folder count.' }
    $snapshot = @(
        $accounts
        foreach ($folder in ($folders | Select-Object -Skip 1 | Sort-Object)) {
            $row = [regex]::Match($folder, '^\s*\[\s*(\d+)\]\s+(\S+)\s+\d+ unread /\s+(\d+)$')
            if (-not $row.Success) {
                throw 'Could not read the folder ID and counts.'
            }
            $id = $row.Groups[1].Value
            $name = $row.Groups[2].Value
            $total = [int] $row.Groups[3].Value
            if (-not $expected.ContainsKey($name) -or $total -ne $expected[$name]) {
                throw 'Unexpected demo folder or message count.'
            }
            $expected.Remove($name)
            $folder
            $messages = @(Invoke-RustleCli $Executable @('messages', $id, '--limit', '100'))
            if ($messages.Count -ne $total) { throw "Missing messages in $name." }
            $messages
        }
    )
    return ($snapshot -join [Environment]::NewLine)
}

if (Get-RustleCredentialNames) { throw 'Refusing to use a runner with existing Rustle credentials.' }
$directory = New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP "upgrade-$([guid]::NewGuid())")
try {
    $env:RUSTLE_HOME = $directory.FullName
    # Since 0.3.0 the demo is memory-only. Seed a file using that release's own
    # storage, keyring and fake engine, without modifying its tracked sources.
    $scopedProfile = $Version -in '0.3.0', '0.4.0'
    if ($scopedProfile) {
        $examples = Join-Path $historical 'crates/cli/examples'
        $null = New-Item -ItemType Directory -Force -Path $examples
        $example = Join-Path $examples 'upgrade-profile.rs'
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'upgrade-profile.rs') -Destination $example
        Push-Location $historical
        try {
            cargo build --locked -p rustle-cli --example upgrade-profile
            if ($LASTEXITCODE -ne 0) { throw "Could not build the $Version profile fixture." }
            $seed = Join-Path $historical 'target/debug/examples/upgrade-profile.exe'
            $null = Invoke-RustleCli $seed @()
        } finally {
            Pop-Location
            Remove-Item -LiteralPath $example
        }
    } else {
        $null = Invoke-RustleCli $old @('demo')
    }
    $database = Join-Path $directory.FullName 'rustle.db'
    [byte[]] $header = Get-Content -LiteralPath $database -AsByteStream -TotalCount 16
    if ($header.Length -ne 16 -or [Text.Encoding]::ASCII.GetString($header).StartsWith('SQLite format 3')) {
        throw 'Expected a populated encrypted database.'
    }
    $before = Get-RustleSnapshot $old

    # windows-native-keyring-store 1.1 uses user.service for generic credentials.
    $shared = 'database-key\.rustle(?![-\w])'
    $scoped = 'database-key\.rustle-[0-9a-f]{16}\b'
    $targets = Get-RustleCredentialNames
    if ($scopedProfile) {
        if ($targets -match $shared -or $targets -notmatch $scoped) {
            throw "Expected a profile-specific $Version database key."
        }
        $originalTargets = $targets
    } elseif ($targets -notmatch $shared -or $targets -match $scoped) {
        throw 'Expected only the historical shared database key.'
    }

    foreach ($phase in @('upgrade', 'reopen')) {
        if ((Get-RustleSnapshot $current) -cne $before) {
            throw "Account, folders or message headers changed during $phase from $Version."
        }
        $targets = Get-RustleCredentialNames
        if ($scopedProfile) {
            if ($targets -cne $originalTargets) { throw "The $Version profile key changed during $phase." }
        } elseif ($targets -notmatch $shared -or $targets -notmatch $scoped) {
            throw "Expected both the original and the migrated database key after $phase."
        }
        Write-Host "Rustle $Version $phase passed with the original account, five folders and 68 messages."
    }
} finally {
    Remove-Item Env:RUSTLE_HOME
    Remove-Item -LiteralPath $directory.FullName -Recurse -Force
    # The disposable runner takes its test keyring entries with it.
}
