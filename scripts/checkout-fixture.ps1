#Requires -Version 7.2
# Private fixtures for measure-checkout.ps1. No user repository is accepted.
function Get-CheckoutScratchRoot {
    param(
        [Parameter(Mandatory)][string]$Parent,
        [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{32}$')][string]$Id,
        [Parameter(Mandatory)][string[]]$Scenario
    )
    # Each client gets a checkout-<GUID> directory. Git for Windows also
    # embeds that leaf in the admin path of the occupied checkout. Reserve
    # room for the admin lock before creating repositories or starting timers.
    $leaf="checkout-$Id"
    $tails=@("$leaf\.git\objects\ff\$([string]::new('0',38))")
    if ('Occupied' -in $Scenario) {
        $tails+="$leaf\.git\worktrees\$leaf-occupied\config.worktree.lock"
    }
    foreach ($name in "sg-checkout-bench-$Id",("rg-"+$Id.Substring(0,16))) {
        $candidate=Join-Path $Parent $name
        $tooLong=@($tails|Where-Object {(Join-Path $candidate $_).Length -ge 260})
        if (!$tooLong.Count) {
            if (Test-Path -LiteralPath $candidate) {throw 'Benchmark scratch directory already exists.'}
            return $candidate
        }
    }
    throw 'The benchmark fixture would exceed the Windows path budget. Supply a shorter -ScratchParent.'
}

function Get-CheckoutInputs {
    $files=[ordered]@{}
    foreach ($name in 'measure-checkout.ps1','verify-checkout.ps1','checkout-fixture.ps1','checkout-benchmark-window.ps1','acceptance-proof.ps1',
        'WindowProbe.cs','release-baselines.ps1','checkout-delay.rs','reference-checkout.ps1','reference-checkout-trace.cs') {
        $files[$name]=(Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $name)).Hash
    }
    $files
}
function Get-CheckoutEvidenceNames([string]$Variant) {
    switch ($Variant) {
        'Git' {'trace.jsonl'}
        'Original' {'reference-private/reference.json','reference-private/git.trace.jsonl'}
        default {'events.tsv','trace.jsonl'}
    }
}

function Get-ClosedTraceDigest([string]$Path) {
    $deadline=[datetime]::UtcNow.AddSeconds(15)
    while ([datetime]::UtcNow -lt $deadline) {
        try {
            $info=Get-Item -LiteralPath $Path
            if ($info.Length -gt 0 -and $info.LastWriteTimeUtc -lt [datetime]::UtcNow.AddMilliseconds(-750)) {
                $handle=[IO.File]::Open($Path,'Open','Read','None')
                try {return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($handle))}
                finally {$handle.Dispose()}
            }
        } catch [IO.IOException] {}
        [Threading.Thread]::Sleep(90)
    }
    throw 'Expected the private trace writer to finish.'
}

function New-CheckoutEnvironment([string]$Program,[string]$Directory,[string]$Scratch,[string]$Git) {
    $start=[Diagnostics.ProcessStartInfo]::new($Program)
    $start.CreateNoWindow=$true
    $start.UseShellExecute=$false
    $start.WorkingDirectory=$Directory
    $vars=$start.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_|EMAIL$)') { [void]$vars.Remove($key) }
    }
    $vars['HOME']=Join-Path $Scratch 'home'
    $vars['GIT_CONFIG_NOSYSTEM']='1'
    $vars['GIT_CONFIG_GLOBAL']='NUL'
    $vars['GIT_ATTR_NOSYSTEM']='1'
    $vars['GIT_TEMPLATE_DIR']=Join-Path $Scratch 'empty'
    $vars['GIT_ALLOW_PROTOCOL']='file'
    $vars['GIT_TERMINAL_PROMPT']='0'
    $vars['GIT_OPTIONAL_LOCKS']='0'
    $vars['LC_ALL']='C'
    $vars['GIT_CEILING_DIRECTORIES']=[IO.Path]::GetDirectoryName($Directory)
    $vars['GIT_AUTHOR_DATE']=$vars['GIT_COMMITTER_DATE']='2026-01-01T01:02:03+0000'
    $vars['GIT_AUTHOR_NAME']=$vars['GIT_COMMITTER_NAME']='Checkout Test'
    $vars['GIT_AUTHOR_EMAIL']=$vars['GIT_COMMITTER_EMAIL']='checkout@example.invalid'
    $vars['PATH']="$(Split-Path -Parent $Git);$env:SystemRoot\System32;$env:SystemRoot"
    $start.StandardOutputEncoding=[Text.Encoding]::UTF8
    $start.StandardErrorEncoding=[Text.Encoding]::UTF8
    $start.RedirectStandardOutput=$true
    $start.RedirectStandardError=$true
    return $start
}

function Invoke-FixtureGit($Fixture,[string[]]$Arguments,[string]$Trace='',[switch]$AllowFailure) {
    $p=New-CheckoutEnvironment $Fixture.Git $Fixture.Repository $Fixture.Output $Fixture.Git
    if ($Trace) { $p.Environment['GIT_TRACE2_EVENT']=$Trace.Replace('\','/') }
    foreach ($arg in $Arguments) { $p.ArgumentList.Add($arg) }
    $child=[Diagnostics.Process]::Start($p)
    try {
        $stdout=$child.StandardOutput.ReadToEndAsync()
        $stderr=$child.StandardError.ReadToEndAsync()
        if (!$child.WaitForExit(180000)) {
            $child.Kill($true)
            throw 'Temporary Git process timed out.'
        }
        $text=$stdout.GetAwaiter().GetResult()
        $errorText=$stderr.GetAwaiter().GetResult()
        if ($AllowFailure) {return @{Exit=$child.ExitCode;Error=$errorText}}
        if ($child.ExitCode -ne 0) {throw "Git $($Arguments[0]) exited $($child.ExitCode). $errorText"}
        $text.TrimEnd()
    } finally { $child.Dispose() }
}

function Get-CheckoutDigest([byte[]]$Bytes) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes))
}

function New-CheckoutFixture([string]$Parent,[string]$Output,[string]$Git,[string]$Scenario) {
    $name='checkout-'+[guid]::NewGuid().ToString('N')
    $repo=Join-Path $Parent $name
    $marker=Join-Path $Parent "$name.sg-bench"
    if ((Test-Path -LiteralPath $repo) -or (Test-Path -LiteralPath $marker)) {throw 'Fixture must be new.'}
    $null=New-Item -ItemType Directory -Path $repo,"$Output\empty","$Output\home"
    [IO.File]::WriteAllText($marker,$name)
    $fixture=@{Repository=$repo;Git=$Git;Output=$Output;Scenario=$Scenario;Heads=@{};Index=@{};Digests=@{}}
    $null=Invoke-FixtureGit $fixture @('init','--quiet','--initial-branch=A','.')
    $null=Invoke-FixtureGit $fixture @('config','core.autocrlf','false')
    $null=Invoke-FixtureGit $fixture @('config','core.fsmonitor','false')
    $null=Invoke-FixtureGit $fixture @('config','gc.auto','0')
    $count=switch($Scenario){
        'Identical' {0}
        'Bulk' {192}
        'Deep' {80}
        'CRLF' {64}
        'Large' {1}
        default {3}
    }
    $prefix=if ($Scenario -eq 'Deep') {'shared/a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/'} else {'common/模块/'}
    $null=[IO.Directory]::CreateDirectory((Join-Path $repo $prefix))
    $utf8=[Text.UTF8Encoding]::new($false)
    $stable=@{}
    function Write-BenchFile([string]$Path,[byte[]]$Value) {
        [IO.File]::WriteAllBytes((Join-Path $repo $Path),$Value)
        $stable[$Path]=Get-CheckoutDigest $Value
    }
    Write-BenchFile 'notes.txt' ($utf8.GetBytes("stable notes"+[char]10))
    Write-BenchFile '.gitattributes' ($utf8.GetBytes("*.bin -text"+[char]10+"*.crlf text eol=crlf"+[char]10))
    $null=[IO.Directory]::CreateDirectory((Join-Path $repo 'unchanged'))
    for ($i=0;$i -lt 256;$i++) {Write-BenchFile "unchanged/$i.txt" ($utf8.GetBytes("shared $i"+[char]10))}
    $suffix=if ($Scenario -eq 'Large') {'bin'} elseif ($Scenario -eq 'CRLF') {'crlf'} else {'txt'}
    foreach($branch in 'A','B') {
        if ($branch -eq 'B') {$null=Invoke-FixtureGit $fixture @('switch','-q','-c','B')}
        for ($i=0;$i -lt $count;$i++) {
            $path="$prefix$i.$suffix"
            if ($suffix -eq 'bin') {
                $data=[byte[]]::new(8MB+[int]($branch -eq 'B'))
                [Random]::new(734+[int]($branch -eq 'B')).NextBytes($data)
            } else {
                $lineEnd=if ($suffix -eq 'crlf') {[Environment]::NewLine} else {[string][char]10}
                $value=if ($branch -eq 'A') {'first'} else {'second version'}
                $data=$utf8.GetBytes(("file $i $value"+$lineEnd)*8)
            }
            Write-BenchFile $path $data
        }
        $null=Invoke-FixtureGit $fixture @('add','--all','--','.')
        $null=Invoke-FixtureGit $fixture @('commit','-q','--allow-empty','-m',"fixture $branch")
        $fixture.Heads[$branch]=Invoke-FixtureGit $fixture @('rev-parse','HEAD')
        $fixture.Index[$branch]=Get-CheckoutDigest ($utf8.GetBytes((Invoke-FixtureGit $fixture @('ls-files','-v','--stage','-z'))))
        $fixture.Digests[$branch]=$stable.Clone()
    }
    $null=Invoke-FixtureGit $fixture @('switch','-q','A')
    $stable=@{}
    if ($Scenario -eq 'Occupied') {
        $null=Invoke-FixtureGit $fixture @('worktree','add','-q','--',"$repo-occupied",'B')
    } elseif ($Scenario -eq 'Untracked') {
        $null=[IO.Directory]::CreateDirectory((Join-Path $repo 'loose'))
        for ($i=0;$i -lt 1200;$i++) {Write-BenchFile "loose/$i.log" ($utf8.GetBytes("untracked $i"))}
    } elseif ($Scenario -eq 'Dirty') {
        Write-BenchFile 'notes.txt' ($utf8.GetBytes('local changes outside checkout scope'))
    } elseif ($Scenario -eq 'Blocked') {
        Write-BenchFile ($prefix+'0.txt') ($utf8.GetBytes('local changes that would be overwritten'))
    }
    foreach ($entry in $stable.GetEnumerator()) {
        foreach ($b in 'A','B') {$fixture.Digests[$b][$entry.Key]=$entry.Value}
    }
    $fixture.Expected=switch($Scenario){'Blocked'{'Blocked'}'Occupied'{'Occupied'}default{'Success'}}
    $fixture.Changed=$count
    $fixture
}

function Assert-CheckoutState($Fixture,[string]$Branch) {
    $repo=$Fixture.Repository
    $ref=Invoke-FixtureGit $Fixture @('symbolic-ref','HEAD')
    $oid=Invoke-FixtureGit $Fixture @('rev-parse','HEAD')
    $index=Get-CheckoutDigest ([Text.Encoding]::UTF8.GetBytes((Invoke-FixtureGit $Fixture @('ls-files','-v','--stage','-z'))))
    if ($ref -cne "refs/heads/$Branch" -or $oid -cne $Fixture.Heads[$Branch] -or $index -cne $Fixture.Index[$Branch]) {
        throw "HEAD or index did not match branch $Branch"
    }
    $expected=$Fixture.Digests[$Branch]
    $rows=[Collections.Generic.List[string]]::new()
    $stack=[Collections.Generic.Stack[string]]::new()
    $stack.Push($repo)
    while ($stack.Count) {
        foreach ($file in ([IO.DirectoryInfo]::new($stack.Pop())).EnumerateFileSystemInfos()) {
            if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected link in fixture.'}
            if ($file.Name -ceq '.git' -and $file.Parent.FullName -eq $repo) {continue}
            if ($file -is [IO.DirectoryInfo]) {$stack.Push($file.FullName);continue}
            $path=[IO.Path]::GetRelativePath($repo,$file.FullName).Replace('\','/')
            $digest=Get-CheckoutDigest ([IO.File]::ReadAllBytes($file.FullName))
            if (!$expected.ContainsKey($path) -or $expected[$path] -cne $digest) {throw "Unexpected file or bytes in $path"}
            $rows.Add("$path $digest")
        }
    }
    if ($rows.Count -ne $expected.Count) {throw 'Missing checkout files.'}
    $rows.Sort([StringComparer]::Ordinal)
    [ordered]@{Branch=$Branch;Head=$oid;Index=$index;Files=$rows.Count
        BytesDigest=Get-CheckoutDigest ([Text.Encoding]::UTF8.GetBytes(($rows -join [char]10)))}
}
