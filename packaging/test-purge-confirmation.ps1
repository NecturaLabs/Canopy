# Tests approval selection with inert targets. Parses the installer, but never runs its entry
# point or deletes a folder. Run with PowerShell 5.1 or PowerShell 7.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0
$installer = Join-Path $PSScriptRoot 'install.ps1'
$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    $installer, [ref]$tokens, [ref]$parseErrors
)
if ($parseErrors.Count -ne 0) {
    throw ($parseErrors -join [Environment]::NewLine)
}
foreach ($name in @('Invoke-ConfirmPurge', 'Invoke-Purge')) {
    $definition = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $true)
    if (-not $definition) { throw "Missing installer function: $name" }
    . ([ScriptBlock]::Create($definition.Extent.Text))
}

$script:targets = @(
    @{ Path = 'first'; Kind = 'vendor'; AppParent = $null },
    @{ Path = 'second'; Kind = 'vendor'; AppParent = $null },
    @{ Path = 'kept'; Kind = 'eframe'; AppParent = $null }
)
$script:verdicts = @{ first = 'delete'; second = 'delete'; kept = 'keep' }
$script:removed = @()
$script:enumerations = 0
$script:approve = $true

function Get-PurgeTargets {
    $script:enumerations++
    return $script:targets
}
function Get-PurgeVerdict($Target) { return $script:verdicts[$Target.Path] }
function Confirm-Action([string]$Question) { return $script:approve }
function Remove-TreeNoFollow([string]$Path) { $script:removed += $Path }
function Say([string]$Message) {}
function Test-Path { throw 'The confirmation test must not inspect real paths.' }
function Remove-Item { throw 'The confirmation test must not delete real paths.' }

$approved = @(Invoke-ConfirmPurge)
if ($approved.Count -ne 2 -or $approved[0].Path -ne 'first' -or $approved[1].Path -ne 'second') {
    throw 'The confirmation did not return exactly the approved records.'
}
$script:verdicts['second'] = 'keep'
Invoke-Purge -Approved $approved
if ($script:enumerations -ne 1 -or ($script:removed -join ',') -ne 'first') {
    throw 'Purge must recheck the approved records without enumerating other targets.'
}

$script:approve = $false
$script:removed = @()
$approved = @(Invoke-ConfirmPurge)
Invoke-Purge -Approved $approved
if ($approved.Count -ne 0 -or $script:removed.Count -ne 0) {
    throw 'Declining confirmation must not approve or remove anything.'
}
Write-Output 'Purge confirmation checks passed.'
