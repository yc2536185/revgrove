#Requires -Version 7.2
# One private Windows desktop per process. Probes never target a user's window.
function Get-CheckoutTrace([string]$Path,[datetime]$Trigger,[datetime]$Ready,[string]$To) {
    $starts=@{}
    $exits=@{}
    $switches=@()
    $histogram=@{}
    foreach ($line in [RevGroveProbe]::ReadRecords($Path)) {
        if ($line -notmatch '"event":"(start|exit|cmd_name)"') {continue}
        $item=$line|ConvertFrom-Json -AsHashtable
        $when=([datetime]$item.time).ToUniversalTime()
        if ($when -lt $Trigger -or $when -gt $Ready) {continue}
        if ($item.event -eq 'start') {$starts[$item.sid]=$when}
        if ($item.event -eq 'exit') {$exits[$item.sid]=@($when,$item.code)}
        if ($item.event -eq 'cmd_name' -and $starts.ContainsKey($item.sid)) {
            $name=[string]$item.name
            $histogram[$name]=1+[int]$histogram[$name]
            if ($name -eq 'switch') {$switches+=@($item.sid)}
        }
    }
    $result=@{Commands=$starts.Count;Histogram=$histogram;Start=$null;Exit=$null;Code=$null}
    if ($switches.Count -gt 1) {throw 'More than one switch for one gesture.'}
    if ($switches.Count) {
        $sid=$switches[0]
        if (!$exits.ContainsKey($sid)) {throw "Missing switch exit for $To"}
        $result.Start=$starts[$sid]
        $result.Exit=$exits[$sid][0]
        $result.Code=$exits[$sid][1]
    }
    $result
}

function Get-BenchHistoryFrame([string[]]$Events) {
    if (!$Events) {return -1}
    $history=[Array]::LastIndexOf($Events,'history-complete')
    $opened=[Array]::LastIndexOf($Events,'repository-open')
    if ($opened -lt 0 -or $history -le $opened -or
        $opened -le [Array]::LastIndexOf($Events,'watch-full') -or
        $opened -le [Array]::LastIndexOf($Events,'write-ok')) {return -1}
    return $history
}

function Read-BenchFrame([string]$Layout) {
    if (!(Test-Path -LiteralPath $Layout)) {return @{}}
    try {return [RevGroveProbe]::ReadShared($Layout)|ConvertFrom-Json -AsHashtable}
    catch [IO.IOException] {return @{}}
}

function Invoke-RustCheckoutBench($Fixture,[string]$Image,[int]$Rounds,[scriptblock]$AfterRound,[bool]$Current) {
    $output=$Fixture.Output
    $exe=Join-Path $output 'revgrove.exe'
    $layout=Join-Path $output 'layout.json'
    $events=Join-Path $output 'events.tsv'
    $trace=Join-Path $output 'trace.jsonl'
    [IO.File]::Copy($Image,$exe)
    if ((Get-FileHash -LiteralPath $Image).Hash -cne (Get-FileHash -LiteralPath $exe).Hash) {throw 'Window image differs.'}
    $probe=[RevGroveProbe]::new()
    $launch=New-CheckoutEnvironment $exe $Fixture.Repository $output $Fixture.Git
    $launch.Environment['REVGROVE_DATA_DIR']=Join-Path $output 'profile'
    $launch.Environment['REVGROVE_UI_LAYOUT']=$layout
    $launch.Environment['REVGROVE_TIMINGS']=$events
    $launch.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
    $launch.RedirectStandardOutput=$false
    $launch.RedirectStandardError=$false
    $launch.StandardOutputEncoding=$null
    $launch.StandardErrorEncoding=$null
    function Read-BenchEvents {
        if (![IO.File]::Exists($events)) {return}
        foreach ($record in [RevGroveProbe]::ReadRecords($events)) {
            ($record -split '\t',2)[1]
        }
    }
    function Wait-BenchStart([string]$Button,[int]$StableMs=0) {
        $watch=[Diagnostics.Stopwatch]::StartNew()
        $candidate=$null
        do {
            $probe.Observe()
            $records=@(Read-BenchEvents)
            $generation=Get-BenchHistoryFrame $records
            $frame=Read-BenchFrame $layout
            if ($generation -ge 0 -and $frame[$Button] -and $frame['commit-0'] -and
                !$frame['plan-confirm'] -and !$frame['plan-cancel']) {
                # A watcher may reload the old client between two rounds
                # without moving the branch row. Restart the quiet interval
                # for either a new history generation or changed geometry.
                $signature="$generation/"+($frame[$Button] -join ',')
                if ($candidate -cne $signature) {
                    $candidate=$signature
                    $since=$watch.ElapsedMilliseconds
                }
                if ($watch.ElapsedMilliseconds-$since -ge $StableMs) {
                    $latest=@(Read-BenchEvents)
                    if ((Get-BenchHistoryFrame $latest) -eq $generation) {
                        return @{Box=$frame[$Button];Offset=$latest.Count}
                    }
                    $candidate=$null
                }
            } else {
                $candidate=$null
            }
            [Threading.Thread]::Sleep(25)
        } while ($watch.Elapsed.TotalSeconds -lt 120)
        throw "No stable $Button before the gesture (events=$($records.Count), history=$generation) in $output"
    }
    try {
        $probe.Start($launch,$Fixture.Repository)
        $box=(Wait-BenchStart 'side-group-1').Box
        $probe.Click($box[0],$box[1],$false)
        for ($step=1;$step -le $Rounds;$step++) {
            $from,$to,$button=if ($step%2) {'A','B','ref-1'} else {'B','A','ref-0'}
            $readyFrame=Wait-BenchStart $button 220
            $box=$readyFrame.Box
            $base=$readyFrame.Offset
            $canConfirm=$null
            $confirm=$null
            $done=$null
            $start=[datetime]::UtcNow
            $probe.Click($box[0],$box[1],$false)
            [Threading.Thread]::Sleep(50)
            $second=[datetime]::UtcNow
            $probe.Click($box[0],$box[1],$false)
            $probe.Pointer(0x200,1,1,0)
            $limit=$start.AddMinutes(3)
            while ([datetime]::UtcNow -lt $limit) {
                $probe.Observe()
                $log=@(Read-BenchEvents|Select-Object -Skip $base)
                $frame=Read-BenchFrame $layout
                if (!$log.Count) {[Threading.Thread]::Sleep(8);continue}
                if (!$confirm -and $log -contains 'plan-ready' -and $frame['plan-confirm']) {
                    if ($Fixture.Expected -ne 'Success') {throw 'Unsafe preview offered confirmation.'}
                    $canConfirm=[datetime]::UtcNow
                    $point=$frame['plan-confirm']
                    $confirm=[datetime]::UtcNow
                    $probe.Click($point[0],$point[1],$false)
                    $probe.Pointer(0x200,1,1,0)
                }
                if ($log -contains 'write-error') {throw "Unexpected write failure. See $output"}
                if (($log -contains 'plan-rejected' -or $log -contains 'checkout-rejected') -and $frame['plan-cancel']) {
                    $done='Blocked'
                    break
                }
                if ($log -contains 'worktree-open-verified' -and $frame['tab-current-1'] -and
                    $probe.Title.Contains('-occupied') -and $log -contains 'history-complete') {
                    $done='Occupied'
                    break
                }
                $w=[Array]::IndexOf($log,'write-ok')
                $open=[Array]::LastIndexOf($log,'repository-open')
                $history=[Array]::LastIndexOf($log,'history-complete')
                if ($w -ge 0 -and $open -gt $w -and $history -gt $open -and
                    $frame['commit-0'] -and $frame['ref-0'] -and $frame['ref-1'] -and
                    !$frame['plan-confirm'] -and !$frame['plan-cancel'] -and
                    (!$Current -or $log -contains 'checkout-ready')) {
                    $done='Success'
                    break
                }
                [Threading.Thread]::Sleep(8)
            }
            $ready=[datetime]::UtcNow
            if ($done -ne $Fixture.Expected) {
                $phase=if ($log -contains 'write-ok') {'refresh'} elseif ($confirm) {'confirmation'} else {'gesture'}
                $reloaded=$log -contains 'watch-full'
                throw "Expected $($Fixture.Expected), observed '$done' at $phase (round=$step, watch-full=$reloaded, events=$($log.Count)) in $output"
            }
            $gitRun=Get-CheckoutTrace $trace $start $ready $to
            if ($done -eq 'Success') {
                if (!$gitRun.Exit -or $gitRun.Code -ne 0) {throw 'Missing successful Git switch.'}
                if (!$Current -and !$confirm) {throw 'Missing v0.4.3 confirmation.'}
                if ($Current -and $Fixture.Scenario -notin 'Dirty','Untracked' -and $confirm) {throw 'Clean switch asked twice.'}
            } elseif ($gitRun.Start) {throw 'Unexpected Git switch for rejected or occupied branch.'}
            $metrics=@($log|Where-Object {$_ -like 'checkout-metrics=*'}|ForEach-Object {$_.Substring(17)|ConvertFrom-Json -AsHashtable})
            if ($Current -and $done -eq 'Success' -and !$metrics.Count) {throw 'Missing application timings.'}
            $row=[pscustomobject]@{
                Round=$step;From=$from;To=$to;Result=$done;TriggerUtc=$start;SecondClickUtc=$second
                CanConfirmUtc=$canConfirm;ConfirmUtc=$confirm;ReadyUtc=$ready
                GitStartUtc=$gitRun.Start;GitExitUtc=$gitRun.Exit;GitCommands=$gitRun.Commands
                CommandsByName=$gitRun.Histogram;Metrics=$metrics
            }
            & $AfterRound $row
            if ($done -eq 'Blocked') {$point=$frame['plan-cancel'];$probe.Click($point[0],$point[1],$false)}
        }
    } finally {
        try {
            if ($null -ne $probe.Child) {
                $exit=$probe.CloseAndMeasure($false)
                if (!$exit.Passed -or $probe.Forced -or $probe.Child.ExitCode -ne 0) {throw "Checkout probe failed to close in $output"}
            }
        } finally { $probe.Dispose() }
    }
}
