#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite lfs-object -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function New-TestPointer([string] $Id,[int] $Size) {
    return ('version https://git-lfs.github.com/spec/v1' + [char]10 + "oid sha256:$Id" + [char]10 + "size $Size" + [char]10)
}
function Get-TestObjectPath([string] $Id) {
    return Join-Path $repo ('.git\lfs\objects\' + $Id.Substring(0,2) + '\' + $Id.Substring(2,2) + '\' + $Id)
}
function Get-TestDigest([string] $Text) {
    return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Text))).ToLowerInvariant()
}
function New-ImportPreview([string] $Path,[string] $Expected) {
    Invoke-CheckoutClick 'lfs-import'
    Wait-CheckoutCondition 'local file input available' { Get-CheckoutRegion 'lfs-object-source' }
    $probe.Text($Path)
    Invoke-CheckoutStep 'lfs-import-preview' $Expected
}
function Approve-LfsObject {
    $prior = Get-CheckoutCount 'lfs-ready'
    Invoke-CheckoutStep 'modules-confirm' 'modules-applied'
    Wait-CheckoutCondition 'LFS inventory refreshed after operation' { (Get-CheckoutCount 'lfs-ready') -gt $prior }
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Object Test')
    $null=Invoke-CheckoutGit @('config','--local','user.email','objects@example.invalid')
    $null=Invoke-CheckoutGit @('remote','add','origin',"$sample\offline")
    $null=Invoke-CheckoutGit @('config','--local','alias.lfs','!echo unexpected > helper-ran')
    $name='a-中文 [1].bin'
    $file=Join-Path $repo $name
    $other=Join-Path $linked $name
    $good=Join-Path $sample 'selected local source.bin'
    $bad=Join-Path $sample 'wrong digest.bin'
    $oid=Get-TestDigest 'hello'
    $wrong=Get-TestDigest 'abcde'
    $pointer=New-TestPointer $oid 5
    $cache=Get-TestObjectPath $oid
    $damaged=Get-TestObjectPath $wrong
    [IO.File]::WriteAllText($file,$pointer)
    [IO.File]::WriteAllText("$repo\b-corrupt.bin",(New-TestPointer $wrong 5))
    [IO.File]::WriteAllText($good,'hello')
    [IO.File]::WriteAllText($bad,'world')
    [IO.File]::WriteAllText("$repo\.gitattributes",'*.bin filter=lfs diff=lfs merge=lfs -text' + [char]10)
    $null=Invoke-CheckoutGit @('add','--all')
    $null=Invoke-CheckoutGit @('commit','--quiet','-m','local pointers')
    $null=Invoke-CheckoutGit @('worktree','add','--quiet','--detach','--',$linked,'HEAD')
    $null=New-Item -ItemType Directory -Path (Split-Path $damaged)
    [IO.File]::WriteAllText($damaged,'wrong')
    $index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
    $secondIndex=Invoke-CheckoutGit @('-C',$linked,'rev-parse','--path-format=absolute','--git-path','index')
    $sibling=(Get-FileHash -LiteralPath $secondIndex).Hash
    $config=(Get-FileHash -LiteralPath "$repo\.git\config").Hash
    $badHash=(Get-FileHash -LiteralPath $damaged).Hash
    Start-CheckoutWindow
    $probe.Resize(1330,960)
    Invoke-CheckoutClick 'action-menu'
    Invoke-CheckoutStep 'lfs-open' 'lfs-ready'
    Invoke-CheckoutClick 'lfs-row-1'
    Invoke-CheckoutStep 'lfs-verify' 'lfs-integrity-ready'
    Wait-CheckoutCondition 'same-size corruption has no replacement action' {
        (Get-CheckoutRegion 'lfs-verify') -and !(Get-CheckoutRegion 'lfs-import') -and !(Get-CheckoutRegion 'lfs-materialize')
    }
    Test-CheckoutValue (Get-FileHash -LiteralPath $damaged).Hash $badHash 'verification kept corrupt object unchanged'
    Invoke-CheckoutClick 'lfs-row-0'
    Invoke-CheckoutStep 'lfs-verify' 'lfs-integrity-ready'
    New-ImportPreview $bad 'modules-failed'
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'False' 'wrong digest did not create an object'
    Invoke-CheckoutClick 'modules-back'
    New-ImportPreview $good 'modules-preview-ready'
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'False' 'preview did not populate the cache'
    [IO.File]::WriteAllText($good,'world')
    Invoke-CheckoutStep 'modules-confirm' 'modules-failed'
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'False' 'late source edit invalidated the review'
    [IO.File]::WriteAllText($good,'hello')
    Invoke-CheckoutStep 'lfs-import-preview' 'modules-preview-ready'
    Approve-LfsObject
    Test-CheckoutValue (Get-FileHash -LiteralPath $cache).Hash.ToLowerInvariant() $oid 'imported SHA-256 matches the selected pointer'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) $pointer 'cache import left the working pointer intact'
    Test-CheckoutValue ([IO.File]::ReadAllText($other)) $pointer 'linked pointer unchanged after import'
    Test-CheckoutValue ([IO.File]::ReadAllText($good)) 'hello' 'user source was not moved or edited'

    Invoke-CheckoutStep 'lfs-verify' 'lfs-integrity-ready'
    Invoke-CheckoutStep 'lfs-materialize' 'modules-preview-ready'
    $edit=$pointer.Replace('size 5','size 4')
    [IO.File]::WriteAllText($file,$edit)
    Invoke-CheckoutStep 'modules-confirm' 'modules-failed'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) $edit 'same-length pointer edit safely retained'
    [IO.File]::WriteAllText($file,$pointer)
    Invoke-CheckoutStep 'modules-refresh' 'lfs-ready'
    Invoke-CheckoutStep 'lfs-verify' 'lfs-integrity-ready'
    Invoke-CheckoutStep 'lfs-materialize' 'modules-preview-ready'
    Approve-LfsObject
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'hello' 'only the reviewed pointer was expanded'
    Test-CheckoutValue ([IO.File]::ReadAllText($other)) $pointer 'sibling pointer still present'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\index").Hash $index 'superproject index unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $secondIndex).Hash $sibling 'linked index unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $cache).Hash.ToLowerInvariant() $oid 'cache content preserved'
    Test-CheckoutValue (Get-FileHash -LiteralPath $damaged).Hash $badHash 'damaged cache never deleted or replaced'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\config").Hash $config 'configuration unchanged'
    Test-CheckoutValue ([IO.File]::Exists("$repo\helper-ran")) 'False' 'repository alias did not execute'
    Test-CheckoutValue (Get-CheckoutCount 'modules-applied') '2' 'import and materialization had separate approvals'
    Test-CheckoutValue (Get-CheckoutCount 'modules-failed') '3' 'wrong digest and both stale actions rejected'
    Invoke-CheckoutClick 'modules-close'
    Restart-CheckoutReadOnly
    Invoke-CheckoutClick 'side-group-0'
    Invoke-CheckoutStep 'wt-1' 'history-complete' -Double
    Invoke-CheckoutClick 'palette'
    Wait-CheckoutCondition 'quick switch visible' { Get-CheckoutRegion 'dismiss-palette' }
    $probe.Text('>Git LFS')
    Wait-CheckoutCondition 'single LFS command available' { (Get-CheckoutRegion 'palette-row-0') -and !(Get-CheckoutRegion 'palette-row-1') }
    $probe.Key(13)
    Wait-CheckoutCondition 'linked report ready' { (Get-CheckoutCount 'lfs-ready') -gt 0 }
    Invoke-CheckoutStep 'lfs-verify' 'lfs-integrity-ready'
    Wait-CheckoutCondition 'read-only verification offers no write controls' {
        (Get-CheckoutRegion 'lfs-verify') -and !(Get-CheckoutRegion 'lfs-import') -and !(Get-CheckoutRegion 'lfs-materialize')
    }
    Test-CheckoutValue ([IO.File]::ReadAllText($other)) $pointer 'read-only inspection retained linked pointer'
    Test-CheckoutValue (Get-CheckoutCount 'modules-applied') '0' 'read-only session verified without any write'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'LFS window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks for local-only verified LFS recovery and read-only linked inspection."
