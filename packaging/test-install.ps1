# End-to-end test of packaging/install.ps1 on Windows: installs, upgrades, breaks and removes a fake
# Canopy from a fake update feed on 127.0.0.1, through the installer's test-only
# CANOPY_INSTALL_BASE_URL. It writes what a real install writes (the Start Menu, the Apps & features
# entry and the user PATH of the current user), so it runs only on a throwaway machine: CI, or with
# -ThisMachineIsDisposable. Needs python for the feed. The PowerShell that runs it also runs the
# installer: run it with Windows PowerShell 5.1 and with PowerShell 7.
param([switch]$ThisMachineIsDisposable)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0
$ProgressPreference = 'SilentlyContinue'
if ($env:OS -ne 'Windows_NT') { throw 'test-install.ps1 runs on Windows only.' }
if ($env:CI -ne 'true' -and -not $ThisMachineIsDisposable) {
    throw 'This test installs into the current user profile; run it in CI or on a machine you can throw away.'
}

$installer = Join-Path $PSScriptRoot 'install.ps1'
$engine = (Get-Process -Id $PID).Path
$target = 'x86_64-pc-windows-msvc'
$appId = 'io.necturalabs.Canopy'
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$appId"
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Canopy.lnk'
$root = Join-Path $env:LOCALAPPDATA 'Programs\Canopy'
if ((Test-Path -LiteralPath $root) -or (Test-Path -LiteralPath $key) -or (Test-Path -LiteralPath $link)) {
    throw 'Canopy is installed here; this test would replace it.'
}
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

$script:checks = 0
$script:failures = @()
function Check([string]$What, $Condition) {
    $script:checks++
    if ($Condition) { Write-Host "ok   $What" }
    else { Write-Host "FAIL $What" -ForegroundColor Red; $script:failures += $What }
}
function Get-Sha([string]$File) { (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant() }
function Get-Text([string]$File) {
    if (Test-Path -LiteralPath $File -PathType Leaf) { return ([IO.File]::ReadAllText($File)).Trim() }
    return $null
}
function Get-PathEntries {
    $value = [string](Get-Item -LiteralPath 'HKCU:\Environment').GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    return @($value -split ';' | Where-Object { $_ -ne '' })
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ('canopy install test ' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
$feed = Join-Path $tmp 'feed'
$out = Join-Path $tmp 'out.txt'
[void](New-Item -ItemType Directory -Path (Join-Path $feed 'canopy'), (Join-Path $feed 'releases\download') -Force)
$pathBefore = Get-PathEntries

# Runs the installer in a process of its own, as a file, and keeps its output and exit code.
function Invoke-Script([string]$File, [string[]]$Options = @()) {
    $ErrorActionPreference = 'Continue'
    & $engine -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $File @Options *> $out
    $script:status = $LASTEXITCODE
    $script:said = [IO.File]::ReadAllText($out)
}
function Invoke-Installer([string[]]$Options = @()) { Invoke-Script $installer $Options }
# The same as `irm ... | iex` with options: the text as a script block, with no file behind it.
function Invoke-Text([string]$Options = '') {
    $ErrorActionPreference = 'Continue'
    $command = "& ([scriptblock]::Create([IO.File]::ReadAllText('$installer'))) $Options"
    & $engine -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command $command *> $out
    $script:status = $LASTEXITCODE
    $script:said = [IO.File]::ReadAllText($out)
}
function Test-Said([string]$Text) {
    # Windows PowerShell wraps what it writes to a file at the window's width.
    return ($said -replace '\s+', ' ').Contains(($Text -replace '\s+', ' '))
}
function Test-NoLeftovers {
    return -not @(Get-ChildItem -LiteralPath $root -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like '.staging.*' -or $_.Name -like '.previous.*' -or $_.Name -like '.lock*' })
}

function Get-ReleaseFolder([int]$Build) { Join-Path $feed "releases\download\canopy-build-$Build" }
# A release of $Build: an archive with a harmless program as canopy.exe, the installer and the
# checksum list. $Extra adds entries to the archive: @{ Name; Text; Attributes }.
function New-Release([int]$Build, [hashtable[]]$Extra = @()) {
    $release = Get-ReleaseFolder $Build
    [void](New-Item -ItemType Directory -Path $release -Force)
    $name = "canopy-build-$Build-$target"
    $zip = Join-Path $release "$name.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
    $program = [IO.File]::ReadAllBytes((Join-Path $env:SystemRoot 'System32\where.exe'))
    $program += [Text.Encoding]::ASCII.GetBytes("canopy $Build")
    $archive = [IO.Compression.ZipFile]::Open($zip, 'Create')
    try {
        $files = [ordered]@{
            'canopy.exe' = $program
            'README.md' = [Text.Encoding]::ASCII.GetBytes("Canopy $Build")
            'LICENSE' = [Text.Encoding]::ASCII.GetBytes('MIT OR Apache-2.0')
            'legal/third-party-notices.txt' = [Text.Encoding]::ASCII.GetBytes('notices')
        }
        foreach ($file in $files.Keys) {
            $stream = $archive.CreateEntry("$name/$file").Open()
            try { $stream.Write($files[$file], 0, $files[$file].Length) } finally { $stream.Dispose() }
        }
        foreach ($e in $Extra) {
            $entry = $archive.CreateEntry($e.Name.Replace('@', $name))
            if ($e.ContainsKey('Attributes')) { $entry.ExternalAttributes = $e.Attributes }
            $bytes = [Text.Encoding]::ASCII.GetBytes($e.Text)
            $stream = $entry.Open()
            try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
        }
    } finally { $archive.Dispose() }
    Copy-Item -LiteralPath $installer -Destination (Join-Path $release 'install.ps1')
    Set-Content -LiteralPath (Join-Path $release 'SHA256SUMS') -Encoding ASCII -Value @(
        "$(Get-Sha $zip)  $name.zip", "$(Get-Sha $installer)  install.ps1")
}
function Publish-Build([int]$Build, [string]$Sha = '') {
    $name = "canopy-build-$Build-$target.zip"
    if (-not $Sha) { $Sha = Get-Sha (Join-Path (Get-ReleaseFolder $Build) $name) }
    $manifest = @{ version = "$Build"; platforms = @{ 'windows-x86_64' = @{
                url = "$base/releases/download/canopy-build-$Build/$name"; sha256 = $Sha } } }
    [IO.File]::WriteAllText((Join-Path $feed 'canopy\latest.json'), ($manifest | ConvertTo-Json -Depth 5))
}

$server = $null
try {
    Copy-Item -LiteralPath $installer -Destination (Join-Path $feed 'canopy\install.ps1')
    $log = Join-Path $tmp 'server.txt'
    $server = Start-Process -FilePath python -PassThru -WindowStyle Hidden -RedirectStandardOutput $log `
        -RedirectStandardError (Join-Path $tmp 'server-errors.txt') `
        -ArgumentList @('-u', '-m', 'http.server', '--bind', '127.0.0.1', '0', '--directory', "`"$feed`"")
    $port = ''
    for ($i = 0; $i -lt 200 -and -not $port; $i++) {
        Start-Sleep -Milliseconds 100
        if ((Get-Content -LiteralPath $log -Raw) -match 'port (\d+)') { $port = $Matches[1] }
    }
    if (-not $port) { throw 'the test feed did not start' }
    $base = "http://127.0.0.1:$port"
    $env:CANOPY_INSTALL_BASE_URL = $base
    $os = Get-CimInstance Win32_OperatingSystem
    Write-Host "$($os.Caption) $($os.Version), PowerShell $($PSVersionTable.PSVersion) ($engine)"
    101, 102, 103 | ForEach-Object { New-Release $_ }

    Write-Host '== first install, as text'
    Publish-Build 101
    Invoke-Text
    Write-Host $said
    Check 'install succeeds' ($status -eq 0)
    Check 'canopy.exe is build 101' ((Get-Text (Join-Path $root 'canopy.exe')) -like '*canopy 101')
    Check 'VERSION is 101' ((Get-Text (Join-Path $root 'VERSION')) -eq '101')
    Check 'notices are installed' (Test-Path -LiteralPath (Join-Path $root 'legal\third-party-notices.txt'))
    Check 'the receipt names the folder' ((Get-Text (Join-Path $root '.canopy-install')) -like "*root=$root*")
    Check 'uninstall.ps1 is the release''s installer' ((Get-Sha (Join-Path $root 'uninstall.ps1')) -eq (Get-Sha $installer))
    $shell = New-Object -ComObject WScript.Shell
    Check 'the Start Menu opens it' ($shell.CreateShortcut($link).TargetPath -eq (Join-Path $root 'canopy.exe'))
    $entry = Get-ItemProperty -LiteralPath $key
    Check 'Apps & features lists build 101' ($entry.DisplayVersion -eq '101' -and $entry.InstallLocation -eq $root)
    Check 'the folder is on the user PATH' ((Get-PathEntries) -contains $root)
    Check 'no leftovers' (Test-NoLeftovers)

    Write-Host '== reinstall, then upgrade, with a file of the user''s in the folder'
    Set-Content -LiteralPath (Join-Path $root 'notes.txt') -Value 'my notes'
    Invoke-Installer
    Check 'reinstall succeeds' ($status -eq 0 -and (Test-Said 'Reinstalled Canopy build 101'))
    Publish-Build 102
    Invoke-Installer
    Check 'upgrade succeeds' ($status -eq 0 -and (Test-Said 'Updated Canopy build 101 -> build 102'))
    Check 'canopy.exe is build 102' ((Get-Text (Join-Path $root 'canopy.exe')) -like '*canopy 102')
    Check 'Apps & features lists build 102' ((Get-ItemProperty -LiteralPath $key).DisplayVersion -eq '102')
    Check 'the user''s file survives' ((Get-Text (Join-Path $root 'notes.txt')) -eq 'my notes')
    Check 'the folder is on the user PATH once' (@((Get-PathEntries) -eq $root).Count -eq 1)
    Check 'no leftovers' (Test-NoLeftovers)

    Write-Host '== refused downloads change nothing'
    Publish-Build 103 ('0' * 64)
    Invoke-Installer
    Check 'a wrong checksum is refused' ($status -ne 0 -and (Test-Said 'checksum mismatch'))
    # A symbolic link's mode (0120777) in the high half of the attributes, as Unix tools write it.
    New-Release 104 @(@{ Name = '@/legal/elsewhere'; Text = 'C:\Windows'; Attributes = -1577123840 })
    Publish-Build 104
    Invoke-Installer
    Check 'an archive with a link is refused' ($status -ne 0 -and (Test-Said 'holds a link'))
    New-Release 104 @(@{ Name = '@/../../outside.txt'; Text = 'outside' })
    Publish-Build 104
    Invoke-Installer
    Check 'an archive that leaves its folder is refused' ($status -ne 0 -and (Test-Said 'outside its own folder'))
    Check 'build 102 is still installed' ((Get-Text (Join-Path $root 'canopy.exe')) -like '*canopy 102')
    Check 'no leftovers' (Test-NoLeftovers)
    Publish-Build 102

    Write-Host '== a locked file stops the upgrade and the old version comes back'
    Publish-Build 103
    $before = Get-Sha (Join-Path $root '.canopy-install')
    $lock = [IO.File]::Open((Join-Path $root 'LICENSE'), 'Open', 'Read', 'Read')
    try { Invoke-Installer } finally { $lock.Dispose() }
    Check 'the upgrade fails' ($status -ne 0 -and (Test-Said 'the previous one was kept'))
    Check 'canopy.exe is build 102' ((Get-Text (Join-Path $root 'canopy.exe')) -like '*canopy 102')
    Check 'the receipt is unchanged' ((Get-Sha (Join-Path $root '.canopy-install')) -eq $before)
    Check 'no leftovers' (Test-NoLeftovers)

    Write-Host '== leftovers of killed upgrades'
    $dead = Join-Path $root '.previous.dead'
    $mixed = Join-Path $root '.previous.mixed'
    [void](New-Item -ItemType Directory -Path $dead, $mixed)
    Set-Content -LiteralPath (Join-Path $dead 'VERSION') -Value '99'
    Set-Content -LiteralPath (Join-Path $mixed 'letter.txt') -Value 'mine'
    Invoke-Installer
    Check 'the upgrade succeeds' ($status -eq 0)
    Check 'a backup of Canopy''s files alone is removed' (-not (Test-Path -LiteralPath $dead))
    Check 'one with a file of the user''s is kept' ((Get-Text (Join-Path $mixed 'letter.txt')) -eq 'mine')

    Write-Host '== a tampered uninstaller is not saved'
    $attached = Join-Path (Get-ReleaseFolder 103) 'install.ps1'
    Set-Content -LiteralPath $attached -Value "# canopy-installer (tampered)`r`nexit 0"
    Invoke-Text
    Check 'the install still succeeds' ($status -eq 0)
    Check 'uninstall.ps1 is not kept' (-not (Test-Path -LiteralPath (Join-Path $root 'uninstall.ps1')))
    Check 'the user is told' (Test-Said 'could not save uninstall.ps1')
    Copy-Item -LiteralPath $installer -Destination $attached -Force
    Invoke-Text
    Check 'the next install saves it' ((Get-Sha (Join-Path $root 'uninstall.ps1')) -eq (Get-Sha $installer))

    Write-Host '== uninstall keeps what is not Canopy''s'
    Invoke-Script (Join-Path $root 'uninstall.ps1')
    Write-Host $said
    Check 'uninstall succeeds' ($status -eq 0)
    Check 'only the user''s files are left' ((@(Get-ChildItem -LiteralPath $root -Force | ForEach-Object { $_.Name } | Sort-Object) -join ',') -eq '.previous.mixed,notes.txt')
    Check 'the Start Menu entry is gone' (-not (Test-Path -LiteralPath $link))
    Check 'the Apps & features entry is gone' (-not (Test-Path -LiteralPath $key))
    Check 'the user PATH is as before' (((Get-PathEntries) -join ';') -eq ($pathBefore -join ';'))
    Invoke-Installer
    Check 'an unclaimed folder with files is not installed into' ($status -ne 0 -and (Test-Said 'was not created by this installer'))
    Remove-Item -LiteralPath $root -Recurse -Force

    Write-Host '== a failed first install leaves nothing, an unclaimed folder never'
    Publish-Build 103 ('0' * 64)
    Invoke-Installer
    Check 'it fails' ($status -ne 0)
    Check 'the folder is gone' (-not (Test-Path -LiteralPath $root))
    Publish-Build 103

    Write-Host '== a first install killed before it claimed the folder'
    [void](New-Item -ItemType Directory -Path (Join-Path $root '.staging.dead\x'), (Join-Path $root '.lock') -Force)
    Set-Content -LiteralPath (Join-Path $root '.lock\pid') -Value '2147483646'
    Invoke-Installer
    Check 'the next run installs' ($status -eq 0 -and (Get-Text (Join-Path $root 'canopy.exe')) -like '*canopy 103')
    Check 'nothing of the killed run is left' (Test-NoLeftovers)
    Invoke-Script (Join-Path $root 'uninstall.ps1')
    Check 'uninstall leaves nothing' (-not (Test-Path -LiteralPath $root))

    Write-Host '== another folder, without PATH, then uninstall and purge'
    $env:CANOPY_INSTALL_DIR = Join-Path $tmp 'My Canopy'
    Invoke-Installer @('-NoPath')
    Check 'install succeeds' ($status -eq 0 -and (Test-Path -LiteralPath (Join-Path $env:CANOPY_INSTALL_DIR 'canopy.exe')))
    Check 'the user PATH is as before' (((Get-PathEntries) -join ';') -eq ($pathBefore -join ';'))
    $data = Join-Path $env:APPDATA $appId
    [void](New-Item -ItemType Directory -Path $data -Force)
    Set-Content -LiteralPath (Join-Path $data 'settings.json') -Value '{}'
    Invoke-Installer @('-Uninstall', '-Purge', '-Yes')
    Check 'uninstall succeeds' ($status -eq 0)
    Check 'the folder is gone' (-not (Test-Path -LiteralPath $env:CANOPY_INSTALL_DIR))
    Check 'the settings are gone' (-not (Test-Path -LiteralPath $data))
    Remove-Item Env:CANOPY_INSTALL_DIR
} finally {
    if ($server) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:CANOPY_INSTALL_BASE_URL, Env:CANOPY_INSTALL_DIR -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failures.Count) {
    Write-Host "$($failures.Count) of $checks installer checks failed:"
    $failures | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "All $checks installer checks passed (PowerShell $($PSVersionTable.PSVersion))."
