#Requires -Version 7.2
# Exercise the public read-only arguments and the application-created secondary
# window on a private desktop. No calls target an existing user workspace.
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int] $TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite snapshot-window -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
function New-VersionCommit([string]$Path,[string]$Name,[string]$Body) {
    [IO.File]::WriteAllText((Join-Path $Path 'sample.txt'),$Body)
    $null=Invoke-CheckoutGit @('-C',$Path,'add','--','sample.txt')
    $null=Invoke-CheckoutGit @('-C',$Path,'-c','user.name=Example','-c','user.email=fixture@example.invalid',
        'commit','--quiet','--no-gpg-sign','-m',$Name)
    return Invoke-CheckoutGit @('-C',$Path,'rev-parse','HEAD')
}
function Read-VersionTrace {
    if (!(Test-Path -LiteralPath $history)) {return $null}
    $last=[RevGroveProbe]::ReadRecords($history) | Select-Object -Last 1
    if ($last) {return ($last | ConvertFrom-Json -AsHashtable)}
}
function Test-VersionWindow([string] $Name,[string[]] $Ids,[switch] $Reject,[switch] $WrongCheckout,[switch] $Child) {
    $probe=[RevGroveProbe]::new()
    $events=Join-Path $run "$Name.tsv"
    $layout=Join-Path $run "$Name.json"
    $history=Join-Path $run "$Name.ndjson"
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_HISTORY_TRACE']=$history
    Write-Host "Window $Name"
    try {
        if ($Child) {
            # Open a real secondary via the same header button used by a user.
            $probe.Start($start,$repo,$true)
            Wait-CheckoutCondition 'source repository' { (Get-CheckoutCount 'history-complete') -eq 1 }
            $selected=(Read-VersionTrace).selected
            Test-CheckoutValue $selected $left 'source window selected left'
            Invoke-CheckoutStep 'open-snapshot-window' 'window-snapshot'
            Invoke-CheckoutClick 'commit-2'
            Wait-CheckoutCondition 'source changed independently' { (Read-VersionTrace).selected -eq $common }
            $caption="只读  ·  $($left.Substring(0,8))"
            Wait-CheckoutCondition 'separate child kept the earlier commit' {
                $probe.CloseCompanion((Split-Path -Leaf $repo),$caption)
            }
            Test-CheckoutValue (Read-VersionTrace).selected $common 'child did not move parent selection'
            Test-CheckoutValue (Get-CheckoutCount 'snapshot-validated') 0 'child did not inherit telemetry'
        } else {
            $probe.StartSnapshot($start,$repo,$Ids,$WrongCheckout.IsPresent)
            if ($Reject) {
                Wait-CheckoutCondition "$Name declined" { (Get-CheckoutCount 'checkout-unavailable') -gt 0 -and (Get-CheckoutRegion 'problem') }
                Test-CheckoutValue (Get-CheckoutCount 'history-complete') 0 'did not display unrelated HEAD'
                Test-CheckoutValue (Get-CheckoutCount 'snapshot-validated') 0 'wrong snapshot rejected before history'
            } else {
                $tip=if ($Ids.Length -eq 1){$Ids[0]}else{$Ids[1]}
                $a=if ($Ids.Length -eq 3){$Ids[2]}else{$Ids[0]}
                $expect=$tip.Substring(0,8)
                if ($Ids.Length -gt 1) {$expect="$($a.Substring(0,8)) → $expect"}
                $signal=if ($Ids.Length -gt 1){'diff-ready'}else{'commit-info-ready'}
                Wait-CheckoutCondition "$Name has the correct version and content" {
                    (Get-CheckoutCount 'snapshot-validated') -eq 1 -and
                    (Get-CheckoutCount 'history-complete') -ge 1 -and (Get-CheckoutCount $signal) -ge 1 -and
                    $probe.Title.EndsWith("只读  ·  $expect") -and (Get-CheckoutRegion 'open-snapshot-window')
                }
                foreach($cycle in 1..2){
                    $visit=Read-VersionTrace
                    Test-CheckoutValue $visit.tip $tip 'history starts at target'
                    Test-CheckoutValue $visit.selected $tip 'target is selected'
                    if ($Ids.Length -gt 1) {
                        Test-CheckoutValue ($visit.compared -join ',') "$a,$tip" 'ordered endpoints'
                        Test-CheckoutValue $visit.ancestor_mode ($Ids.Length -eq 3) 'explicit base preserved'
                        Wait-CheckoutCondition 'comparison actions painted' {
                            (Get-CheckoutRegion 'leave-compare') -and
                            (([bool](Get-CheckoutRegion 'compare-endpoint-base')) -eq ($Ids.Length -eq 3))
                        }
                    }
                    if($cycle -eq 1){
                        $count=Get-CheckoutCount 'history-complete'
                        $probe.Key(0x74)
                        Wait-CheckoutCondition 'refresh preserved the requested version' {
                            (Get-CheckoutCount 'history-complete') -gt $count -and $probe.Title.EndsWith("只读  ·  $expect")
                        }
                    }
                }
                if($Ids.Length -gt 1){
                    Invoke-CheckoutClick 'swap'
                    Wait-CheckoutCondition 'comparison direction reversed in this window only' {
                        $r=Read-VersionTrace
                        $other=if($Ids.Length -eq 3){$Ids[2]}else{$tip}
                        $r.compared -and ($r.compared -join ',') -ceq "$other,$($Ids[0])"
                    }
                }else{
                    Invoke-CheckoutClick 'details'
                    Wait-CheckoutCondition 'back from details opened the same patch' {(Get-CheckoutCount 'diff-ready') -gt 0}
                }
            }
        }
        foreach($key in 'action-menu','sync-push','sync-pull','connect-init','connect-clone','add-worktree'){
            if(Get-CheckoutRegion $key){throw "Write entry in read-only window $key"}
        }
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no write acknowledgements'
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(12000) -or $probe.Child.ExitCode -ne 0){
            throw "Unclean exit $Name"
        }
        $report.Checks.Add("clean exit $Name")
    } finally {
        $probe.Dispose()
        if($probe.Forced){$report.Forced=$true}
    }
}

$report.Forced=$false
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $common=New-VersionCommit $repo 'Shared root' 'common'
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    $right=New-VersionCommit $linked 'Selected child' 'new content'
    $left=New-VersionCommit $repo 'Current branch' 'main content'
    $null=Invoke-CheckoutGit @('-c','user.name=Example','-c','user.email=fixture@example.invalid','tag','--no-sign','-a','test-tag','-m','test',$right)
    $tag=Invoke-CheckoutGit @('rev-parse','refs/tags/test-tag')
    $profile=Join-Path $run 'data\session.json'
    @{schema=2;library=@{current=0;spaces=@(@{name='unrelated';tabs=@($linked,$sample);selected=1;repos=@()})}} |
        ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    $initial=(Get-FileHash -LiteralPath $profile).Hash
    $index=Invoke-CheckoutGit @('rev-parse','--path-format=absolute','--git-path','index')
    $before=(Get-FileHash -LiteralPath $index).Hash
    Test-VersionWindow 'single' @($right)
    Test-VersionWindow 'pair' @($left,$right)
    Test-VersionWindow 'base' @($left,$right,$common)
    Test-VersionWindow 'bad-base' @($left,$right,$left) -Reject
    Test-VersionWindow 'missing' @(('f'*40)) -Reject
    Test-VersionWindow 'annotated-object' @($tag) -Reject
    Test-VersionWindow 'changed-checkout' @($right) -WrongCheckout -Reject
    Test-VersionWindow 'child' @() -Child
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $initial 'shared profile unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $before 'index unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $left 'original HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $right 'other HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain')) '' 'clean original worktree'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'status','--porcelain')) '' 'clean linked worktree'
    if($report.Forced){throw 'Forced version window shutdown'}
    $report.Passed=$true
    $report.ExitCode=0
} catch {
    $report.Error=$_.Exception.Message
    throw
} finally {
    $probe.Dispose()
    $report|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
Write-Host "PASS $($report.Checks.Count) read-only commit, comparison and child-window checks"
