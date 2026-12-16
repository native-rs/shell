#requires -Version 7.4
# Parse the production QA script; execute only its receipt comparator on synthetic records.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$scriptFile = Join-Path $PSScriptRoot 'test-stock-desktop.ps1'
$errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($scriptFile, [ref]$null, [ref]$errors)
if ($errors.Count -ne 0) { throw ($errors | Out-String) }
$fn = $ast.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Assert-Progress'}, $true)
if (!$fn) { throw 'No receipt validator found.' }
. ([scriptblock]::Create($fn.Extent.Text))
$fixture = [ordered]@{
    schema = 1; run = 'A'; lab = 'B'; build = 'C'; probe = 'D'
    layout = 'E'; policy = 'F'; logon = 'L1'; created = '100'
}
$a = $fixture | ConvertTo-Json | ConvertFrom-Json
$b = $fixture | ConvertTo-Json | ConvertFrom-Json
$b.logon = 'L2'; $b.created = '200'
$fixture.logon = 'L3'; $fixture.created = '300'
Assert-Progress $b @($a)
Assert-Progress $fixture @($a,$b)
$bad = @{
    schema=2; run='other'; lab='other'; build='other'; probe='other'; layout='other'
    policy='other'; created='200'; logon='L1'
}
foreach ($key in $bad.Keys) {
    $changed = $fixture | ConvertTo-Json | ConvertFrom-Json
    $changed.$key = $bad.$key
    $failed = $false
    try { Assert-Progress $changed @($a,$b) } catch { $failed = $true }
    if (!$failed) { throw "Accepted an invalid $key" }
}
'PASS: parse, all three phases, rejected nine receipt mismatches'
if (!$IsWindows) {
    $refused = $false
    try {
        & $scriptFile -Phase Baseline -ExpectedSid test -ProbeSha256 ('0' * 64) -Run ([guid]::NewGuid())
    } catch { $refused = $_.Exception.Message -ceq 'Interactive Windows 11 x64 lab only.' }
    if (!$refused) { throw 'Unexpected result on unsupported host.' }
    'PASS: unsupported host refused before any evidence write'
}
