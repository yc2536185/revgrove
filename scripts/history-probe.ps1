#Requires -Version 7.2
# Return the number of fully visible rows minus one, independently of the
# application's paging model. Two reads of an old frame can be identical
# while WM_SIZE is in flight. Bind the rows to the current client first.
function Get-SgHistoryPageStep {
    param(
        [Parameter(Mandatory)]$Probe,
        [Parameter(Mandatory)][string]$Layout,
        [Parameter(Mandatory)][int]$TimeoutSeconds,
        [Parameter(Mandatory)][int]$Height,
        [Parameter(Mandatory)][int]$First,
        [Parameter(Mandatory)][int]$Second
    )
    $scale=$Probe.PixelScale()
    for ($i=0; $i -lt 5; $i++) {
        $Probe.Resize([int](1320*$scale), [int](($Height+9*$i)*$scale))
        $deadline=$Probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
        $last=''
        $measured=$false
        do {
            $Probe.Observe()
            $prior=$last
            $last=''
            try {
                $client=$Probe.ClientSizeDips()
                $frame=[RevGroveProbe]::ReadShared($Layout) | ConvertFrom-Json -AsHashtable
                $right=$frame['preferences']
                $bottom=$frame['activity-open']
                $rail=$frame['rail-history']
                $a=$frame["commit-$First"]
                $b=$frame["commit-$Second"]
                if ($right -and $bottom -and $rail -and $a -and $b -and
                    $right[2] -gt 4 -and $bottom[3] -gt 4 -and $a[3] -gt 4 -and $b[3] -gt 4) {
                    $dx=$client[0]-$right[0]-$right[2]/2
                    $dy=$client[1]-$bottom[1]-$bottom[3]/2
                    # Height probes are only 9 logical pixels apart. Reject
                    # the preceding size even on a height-only resize.
                    if ($dx -ge -1 -and $dx -le 16 -and $dy -ge -1 -and $dy -le 5) {
                        $last=(@($client)+$right+$bottom+$rail+$a+$b) -join ','
                        if ($last -ceq $prior) {
                            $measured=$true
                            break
                        }
                    }
                }
            } catch [IO.IOException] {
                # The current frame is being replaced.
            }
            Start-Sleep -Milliseconds 60
        } while ($Probe.Clock.Elapsed.TotalSeconds -lt $deadline)
        if (!$measured) {throw "No painted history at the resized client bounds. See $Layout"}
        $h=$rail[3]
        $pitch=$a[3]
        if ([math]::Abs($b[1]-$a[1]-$pitch) -gt 1) {throw 'Expected adjacent displayed rows.'}
        # Integer probing loses sub-pixel precision close to a row boundary.
        if ($h % $pitch -gt 1 -and $h % $pitch -lt $pitch-1 -and $h -ge 3*$pitch) {
            $step=[int][math]::Floor($h/$pitch)-1
            Write-Host "History page client=$($client -join 'x') rail=$h pitch=$pitch step=$step gaps=$dx,$dy"
            return $step
        }
    }
    throw 'Could not establish an unambiguous measured viewport.'
}

# A model event can precede the first painted frame that reflects it. Read
# all controls from one snapshot. Never retransmit a click or query.
function Wait-SgHistoryFrame {
    param(
        [Parameter(Mandatory)]$Probe,
        [Parameter(Mandatory)][string]$Layout,
        [Parameter(Mandatory)][double]$Deadline,
        [Parameter(Mandatory)][string[]]$Present,
        [string[]]$Absent=@(),
        [string]$Focused=''
    )
    $previous=''
    do {
        $prior=$previous
        $previous=''
        $Probe.Observe()
        try {
            $frame=[RevGroveProbe]::ReadShared($Layout) | ConvertFrom-Json -AsHashtable
            $ready=$true
            foreach($name in $Present) {
                $bounds=$frame[$name]
                if (!$bounds -or $bounds[2] -le 4 -or $bounds[3] -le 4) {
                    $ready=$false
                    break
                }
            }
            if ($ready) {
                foreach($name in $Absent) {
                    if ($frame.Contains($name)) { $ready=$false; break }
                }
            }
            if ($ready -and !$Focused) {
                $previous=($Present |ForEach-Object { $frame[$_] -join ',' }) -join '|'
                $ready=$previous -ceq $prior
            }
            if ($ready -and $Focused) {
                # The active handler must be inside the requested field,
                # not a toolbar behind the popup. Check again before WM_CHAR.
                $box=$frame[$Focused]
                $handler=$frame['text-input-ready']
                $ready=$box -and $handler -and $handler[2] -gt 0 -and $handler[3] -gt 0 -and
                    [math]::Abs($handler[0]-$box[0])+2 -lt $box[2]/2 -and
                    [math]::Abs($handler[1]-$box[1])+2 -lt $box[3]/2
                if ($ready) {
                    $previous=($box+$handler) -join ','
                    $ready=$prior -ceq $previous
                }
            }
            if ($ready) { return }
        } catch [IO.IOException] {
            # No file available during a frame replacement.
        }
        [Threading.Thread]::Sleep(60)
    } while ($Probe.Clock.Elapsed.TotalSeconds -lt $Deadline)
    throw "History layout did not show [$Present] without [$Absent]. $($Probe.Diagnostics('history-layout',$Layout)). See $Layout"
}

function Send-SgHistoryQuery {
    param(
        [Parameter(Mandatory)]$Probe,
        [Parameter(Mandatory)][string]$Layout,
        [Parameter(Mandatory)][int]$TimeoutSeconds,
        [Parameter(Mandatory)][string]$Text,
        [string]$IdTrace
    )
    # Mode selection moves focus to the input. Keep testing that behavior
    # without a second click, even when the first paint is delayed.
    $deadline=$Probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    Wait-SgHistoryFrame $Probe $Layout $deadline -Present 'history-search','history-search-mode' -Absent '已加载','全仓 ID','history-clear' -Focused 'history-search'
    if ($IdTrace) { $skip=[RevGroveProbe]::ReadRecords($IdTrace).Count }
    $Probe.Text($Text)
    Wait-SgHistoryFrame $Probe $Layout $deadline -Present 'history-search','history-clear' -Absent '已加载','全仓 ID'
    if (!$IdTrace) { return }

    # A truncated but still unique prefix could resolve to the same commit.
    # Verify the full ID reached Git in this query, not an earlier request.
    do {
        $Probe.Observe()
        $records=[RevGroveProbe]::ReadRecords($IdTrace)
        for (; $skip -lt $records.Count; $skip++) {
            $line=$records[$skip]
            if ($line.Contains('"event":"start"') -and $line.Contains('--disambiguate=')) {
                $entry=$line | ConvertFrom-Json
                if ($entry.argv -ccontains 'rev-parse' -and
                    $entry.argv -ccontains "--disambiguate=$Text") { return }
            }
        }
        [Threading.Thread]::Sleep(65)
    } while ($Probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    throw "No Git lookup for the complete input ID. See $IdTrace"
}
