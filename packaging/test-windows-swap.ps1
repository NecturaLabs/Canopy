# Tests only the swap helpers in a disposable directory. Does not run the installer or change
# integration settings. Run with Windows PowerShell 5.1 or PowerShell 7.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0
$installer = Join-Path $PSScriptRoot 'install.ps1'
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($installer, [ref]$tokens, [ref]$errors)
if ($errors.Count -ne 0) { throw ($errors -join [Environment]::NewLine) }
foreach ($name in @('Assert-SwapEntry', 'Get-SwapEntry', 'Assert-SwapDirectory', 'Move-SwapEntry', 'Move-Entries', 'Undo-Swap', 'Clear-PreviousSwap')) {
    $definition = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $true)
    if ($definition) { . ([ScriptBlock]::Create($definition.Extent.Text)) }
}

function Fail([string]$Why) { throw $Why }
function Warn([string]$Why) { throw $Why }

function Assert-Text([string]$File, [string]$Expected) {
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) {
        throw "Expected to keep $File"
    }
    if ((Get-Content -Raw -LiteralPath $File).TrimEnd() -ne $Expected) {
        throw "Unexpected contents in $File"
    }
}
function Put([string]$Directory, [string]$Name, [string]$Text) {
    Set-Content -LiteralPath (Join-Path $Directory $Name) -Value $Text
}
$InstalledEntries = @('canopy.exe', 'README.md', 'LICENSE', 'legal', 'VERSION', 'uninstall.ps1', '.canopy-install')
$owned = @($InstalledEntries | Where-Object { $_ -ne '.canopy-install' })
$fixture = Join-Path ([IO.Path]::GetTempPath()) ('canopy-swap-' + [Guid]::NewGuid().ToString('N'))
$root = Join-Path $fixture 'app'
$staged = Join-Path $fixture 'incoming'
$previous = Join-Path $root '.previous.this-swap'
try {
    New-Item -ItemType Directory -Path $root, $staged, $previous | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $root 'user-folder'), (Join-Path $root '.previous.older') | Out-Null
    Put $root 'canopy.exe' 'old application'
    Put $root VERSION 'old version'
    Put $root '.canopy-install' 'receipt'
    Put $root 'notes.txt' 'unrelated notes'
    Put (Join-Path $root 'user-folder') 'notes.txt' 'unrelated subfolder'
    Put (Join-Path $root '.previous.older') 'retained.txt' 'older recovery file'

    Move-Entries $root $previous $owned
    Assert-Text (Join-Path $root 'notes.txt') 'unrelated notes'
    Assert-Text (Join-Path $root 'user-folder/notes.txt') 'unrelated subfolder'
    Assert-Text (Join-Path $root '.canopy-install') 'receipt'
    Assert-Text (Join-Path $previous 'canopy.exe') 'old application'
    Assert-Text (Join-Path $previous VERSION) 'old version'

    Put $staged 'canopy.exe' 'new application'
    Put $staged VERSION 'new version'
    Put $root VERSION 'introduced during the swap'
    $moved = [Collections.Generic.List[string]]::new()
    $failed = $false
    try {
        Move-Entries $staged $root @('canopy.exe', 'VERSION') $moved
    } catch {
        if ($_.Exception.Message -notlike 'will not replace an existing entry:*') { throw }
        $failed = $true
    }
    if (-not $failed -or $moved.Count -ne 1 -or $moved[0] -ne 'canopy.exe') {
        throw 'Only the successfully moved new file should be recorded.'
    }
    if (Undo-Swap $root $previous 'in' ($moved.ToArray())) {
        throw 'Rollback must report the collision and keep the old version file aside.'
    }
    Assert-Text (Join-Path $root 'canopy.exe') 'old application'
    Assert-Text (Join-Path $root VERSION) 'introduced during the swap'
    Assert-Text (Join-Path $previous VERSION) 'old version'
    Assert-Text (Join-Path $root 'notes.txt') 'unrelated notes'
    $invalidDestination = Join-Path $root 'user-folder'
    $sourceEntry = Get-SwapEntry (Join-Path $staged VERSION)
    $refused = $false
    try { Move-SwapEntry $sourceEntry $invalidDestination } catch { $refused = $true }
    if (-not $refused) { throw 'Moving to an occupied directory must not nest the source inside it.' }
    Assert-Text (Join-Path $staged VERSION) 'new version'
    Assert-Text (Join-Path $root 'user-folder/notes.txt') 'unrelated subfolder'
    Assert-Text (Join-Path $root '.previous.older/retained.txt') 'older recovery file'
    $success = Join-Path $fixture 'successful-app'
    $incoming = Join-Path $fixture 'successful-incoming'
    $checkPrevious = Join-Path $success '.previous.this-swap'
    $older = Join-Path $success '.previous.older'
    New-Item -ItemType Directory -Path $success, $incoming, $checkPrevious, $older | Out-Null
    Put $success 'canopy.exe' 'old application'
    Put $success 'sidecar.txt' 'unrelated'
    Put $older 'retained.txt' 'older recovery file'
    Put $incoming 'canopy.exe' 'new application'
    $moved = [Collections.Generic.List[string]]::new()
    Move-Entries $success $checkPrevious $owned
    Move-Entries $incoming $success @('canopy.exe') $moved
    Clear-PreviousSwap $checkPrevious
    if (Test-Path -LiteralPath $checkPrevious) { throw 'This completed swap must clean only its own backup.' }
    Assert-Text (Join-Path $success 'canopy.exe') 'new application'
    Assert-Text (Join-Path $success 'sidecar.txt') 'unrelated'
    Assert-Text (Join-Path $older 'retained.txt') 'older recovery file'
    if ($env:OS -eq 'Windows_NT') {
        # Windows refuses a rename when an open reader did not share deletion.
        # Exercise the real sharing violation after one staged file has moved.
        $lockedApp = Join-Path $fixture 'locked-app'
        $lockedIncoming = Join-Path $fixture 'locked-incoming'
        $lockedBackup = Join-Path $lockedApp '.previous.this-swap'
        $retainedBackup = Join-Path $lockedApp '.previous.older'
        New-Item -ItemType Directory -Path $lockedApp, $lockedIncoming, $lockedBackup, $retainedBackup | Out-Null
        Put $lockedApp 'canopy.exe' 'old locked-test application'
        Put $lockedApp VERSION '1995'
        Put $lockedApp '.canopy-install' "root=$lockedApp`r`nversion=1995"
        Put $lockedApp 'sidecar.txt' 'unrelated locked-test file'
        Put $retainedBackup 'retained.txt' 'older locked-test recovery'
        Put $lockedIncoming 'canopy.exe' 'new locked-test application'
        Put $lockedIncoming VERSION '1996'

        $receipt = Join-Path $lockedApp '.canopy-install'
        $receiptHash = (Get-FileHash -LiteralPath $receipt -Algorithm SHA256).Hash
        $oldAppHash = (Get-FileHash -LiteralPath (Join-Path $lockedApp 'canopy.exe') -Algorithm SHA256).Hash
        $oldVersionHash = (Get-FileHash -LiteralPath (Join-Path $lockedApp VERSION) -Algorithm SHA256).Hash
        $incomingVersion = Join-Path $lockedIncoming VERSION
        Move-Entries $lockedApp $lockedBackup $owned
        $moved = [Collections.Generic.List[string]]::new()
        $lock = [IO.File]::Open($incomingVersion, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
        $sharingDenied = $false
        try {
            Move-Entries $lockedIncoming $lockedApp @('canopy.exe', 'VERSION') $moved
        } catch {
            $cause = $_.Exception
            while ($cause.InnerException) { $cause = $cause.InnerException }
            # ERROR_SHARING_VIOLATION, not an unrelated filesystem error.
            if ($cause -isnot [IO.IOException] -or ($cause.HResult -band 0xffff) -ne 32) { throw }
            $sharingDenied = $true
        } finally {
            $lock.Dispose()
        }
        if (-not $sharingDenied -or $moved.Count -ne 1 -or $moved[0] -ne 'canopy.exe') {
            throw 'The lock must stop the second staged move, after recording the first.'
        }
        Assert-Text (Join-Path $lockedApp 'canopy.exe') 'new locked-test application'
        Assert-Text $incomingVersion '1996'
        if (-not (Undo-Swap $lockedApp $lockedBackup 'in' ($moved.ToArray()))) {
            throw 'A staged-file sharing violation should allow a complete rollback.'
        }
        if ((Get-FileHash -LiteralPath (Join-Path $lockedApp 'canopy.exe') -Algorithm SHA256).Hash -ne $oldAppHash -or
            (Get-FileHash -LiteralPath (Join-Path $lockedApp VERSION) -Algorithm SHA256).Hash -ne $oldVersionHash) {
            throw 'Rollback did not restore exact original owned file bytes.'
        }
        if ((Get-FileHash -LiteralPath $receipt -Algorithm SHA256).Hash -ne $receiptHash) {
            throw 'Rollback changed the previous installer receipt.'
        }
        if (Test-Path -LiteralPath $lockedBackup) { throw 'A successful rollback retained its own backup.' }
        Assert-Text (Join-Path $lockedApp 'sidecar.txt') 'unrelated locked-test file'
        Assert-Text (Join-Path $retainedBackup 'retained.txt') 'older locked-test recovery'
        Assert-Text $incomingVersion '1996'
        Write-Output 'After a Windows sharing violation, rollback restored the original file bytes and preserved the receipt.'
    }
    Write-Output 'Installer-owned swap and collision-safe rollback checks passed.'
} finally {
    if (Test-Path -LiteralPath $fixture) { Remove-Item -LiteralPath $fixture -Recurse -Force }
}
