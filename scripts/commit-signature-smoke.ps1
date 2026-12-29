#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(10,300)] [int] $TimeoutSeconds = 90
)

# Only generated repositories on a private Windows desktop. No interactive
# repository path and no global mouse, keyboard, clipboard or profile changes.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
$root = Split-Path -Parent $PSScriptRoot
$base = Join-Path $root ('.local\commit-signature-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-SignatureProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_|SSH_|GPG|GNUPG)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['USERPROFILE'] = $homeDir
    $vars['TMP'] = $tempDir
    $vars['TEMP'] = $tempDir
    $vars['GIT_CEILING_DIRECTORIES'] = $dir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    return $info
}

function Invoke-SignatureGit([string[]] $Arguments) {
    $info = New-SignatureProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode))" }
        return $output.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

function Wait-SignatureEvent([string]$Event, [int]$Count=1) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        if (Test-Path -LiteralPath $timing) {
            $matches = @([RevGroveProbe]::ReadRecords($timing) -match "\t$Event$")
            if ($matches.Count -ge $Count) {
                [Threading.Thread]::Sleep(140)
                return
            }
        }
        [Threading.Thread]::Sleep(80)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No $Event occurrence $Count. See $timing"
}

function Read-SignatureLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}

function Wait-SignatureControl([string]$Id,[switch]$Click) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        $bounds = (Read-SignatureLayout)[$Id]
        if ($bounds -and $bounds[2] -gt 4 -and $bounds[3] -gt 4) {
            if($Click) {$probe.Click($bounds[0], $bounds[1], $false)}
            $report.Controls.Add($Id)
            [Threading.Thread]::Sleep(145)
            return
        }
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No visible control $Id. See $layout"
}


function Get-SignatureSnapshot {
    $objects=Get-ChildItem -LiteralPath "$repo\.git\objects" -File -Recurse | Sort-Object FullName | ForEach-Object {$_.FullName}
    $snapshot=[ordered]@{
        Objects=$objects
        Head=Invoke-SignatureGit @('rev-parse','HEAD')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Refs=Invoke-SignatureGit @('show-ref')
        Log=Invoke-SignatureGit @('reflog','show','--no-show-signature','--format=%H','HEAD')
    }
    return ($snapshot|ConvertTo-Json -Compress)
}

function New-SignatureTestIdentity([string]$Name) {
    $info=New-SignatureProcess $tool
    $info.WorkingDirectory=$dir
    $info.Environment.Clear()
    $info.Environment['SystemRoot']=Split-Path -Parent ([Environment]::SystemDirectory)
    $info.Environment['HOME']=$homeDir
    $info.Environment['USERPROFILE']=$homeDir
    $info.Environment['ProgramData']=$tempDir
    $info.Environment['TMP']=$tempDir
    $info.Environment['TEMP']=$tempDir
    foreach($arg in '-q','-t','ed25519','-C','fixture@example.invalid','-N','','-f',$Name) {$info.ArgumentList.Add($arg)}
    $info.RedirectStandardInput=$true
    $child=[Diagnostics.Process]::Start($info)
    try{
        $child.StandardInput.Close()
        $child.WaitForExit()
        if ($child.ExitCode) {throw 'Unable to create the temporary Ed25519 fixture.'}
    } finally {$child.Dispose()}
    $key=[IO.File]::ReadAllText((Join-Path $dir "$Name.pub")).Trim()
    if (!$key.StartsWith('ssh-ed25519 ')) {throw 'Unexpected test key type.'}
    return $key
}

function Test-SignatureKey([string]$Key,[string]$Outcome) {
    Wait-SignatureControl 'signature-open' -Click
    Wait-SignatureControl 'signature-disabled'
    Wait-SignatureControl 'signature-prompt'
    Wait-SignatureControl 'signature-key' -Click
    $probe.Text($Key)
    Wait-SignatureControl 'signature-verify' -Click
    Wait-SignatureControl $Outcome
    if($Outcome -eq 'signature-matched'){
        Wait-SignatureControl 'signature-key' -Click
        $probe.Text('x')
        Wait-SignatureControl 'signature-prompt'
        if ((Read-SignatureLayout).Contains('signature-matched')) {throw 'A different key inherited a successful check.'}
    }
    Wait-SignatureControl 'signature-back' -Click
}

function Test-LocalSignature {
    $dir=$base
    $repo=Join-Path $dir 'main'
    $data=Join-Path $dir 'data'
    $template=Join-Path $dir 'empty'
    $homeDir=Join-Path $dir 'home'
    $tempDir=Join-Path $dir 'temp'
    $null=New-Item -ItemType Directory -Path $repo,$homeDir,$data,$template,$tempDir
    $config=Join-Path $dir 'empty.gitconfig'
    $null=New-Item -ItemType File -Path $config
    $layout=Join-Path $dir 'layout.json'
    $timing=Join-Path $dir 'events.tsv'
    $trace=Join-Path $dir 'git.jsonl'
    $report=[ordered]@{
        Passed=$false
        Controls=[Collections.Generic.List[string]]::new()
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
    }
    $probe=[RevGroveProbe]::new()
    try {
        $null=Invoke-SignatureGit @('init','-q','-b','main','.')
        if ([IO.Path]::GetFullPath((Invoke-SignatureGit @('rev-parse','--show-toplevel'))) -ne $repo) {
            throw 'Unexpected fixture root.'
        }
        $null=Invoke-SignatureGit @('config','--local','user.name','Signature UI')
        $null=Invoke-SignatureGit @('config','--local','user.email','review@example.invalid')
        $null=Invoke-SignatureGit @('config','--local','core.autocrlf','false')
        $seed=Join-Path $repo 'seed.txt'
        [IO.File]::WriteAllText($seed,'original')
        $null=Invoke-SignatureGit @('add','seed.txt')
        $null=Invoke-SignatureGit @('commit','-qm','Initial')
        $baseId=Invoke-SignatureGit @('rev-parse','HEAD')
        $tool=Join-Path ([Environment]::SystemDirectory) 'OpenSSH\ssh-keygen.exe'
        if (!(Test-Path -LiteralPath $tool -PathType Leaf)) {throw 'The Windows OpenSSH client is needed to generate this fixture.'}
        $program=$tool.Replace('\','/')
        if ($program -notmatch '^[A-Za-z]:/[a-zA-Z0-9/_.-]+$'){throw 'Use an OS path without shell syntax for this signing fixture.'}
        $tree=Invoke-SignatureGit @('rev-parse','HEAD^{tree}')
        $raw=Join-Path $dir 'fixture'
        $identity='Fixture <fixture@example.invalid> 1700000000 +0000'
        $pgp=@("tree $tree","parent $baseId","author $identity","committer $identity",'gpgsig -----BEGIN PGP SIGNATURE-----',' placeholder',' -----END PGP SIGNATURE-----','','OpenPGP header only','') -join [char]10
        [IO.File]::WriteAllText($raw,$pgp)
        $header=Invoke-SignatureGit @('hash-object','-w','-t','commit','--no-filters',$raw)
        $null=Invoke-SignatureGit @('update-ref','refs/heads/main',$header,$baseId)
        try{
            $public=New-SignatureTestIdentity 'test-key'
            $other=New-SignatureTestIdentity 'other-key'
            $null=Invoke-SignatureGit @('-c','gpg.format=ssh','-c',"gpg.ssh.program=$program",'-c','user.signingkey=../test-key','commit','-S','--allow-empty','-qm','已签名的测试提交')
        }finally{
            # No generated private or public key files remain after signing.
            foreach ($file in 'test-key','test-key.pub','other-key','other-key.pub'){
                $keyPath=Join-Path $dir $file
                if(Test-Path -LiteralPath $keyPath){Remove-Item -LiteralPath $keyPath}
            }
        }
        $signed=Invoke-SignatureGit @('rev-parse','HEAD')
        $text=Invoke-SignatureGit @('cat-file','commit',$signed)
        if (!$text.Contains("parent $header") -or !$text.Contains('gpgsig -----BEGIN SSH SIGNATURE-----')) {throw 'Unexpected SSH fixture.'}
        [IO.File]::WriteAllText($raw,$text.Replace("parent $header","parent $signed")+[char]10+'unsigned change'+[char]10)
        $altered=Invoke-SignatureGit @('hash-object','-w','-t','commit','--no-filters',$raw)
        $null=Invoke-SignatureGit @('update-ref','refs/heads/main',$altered,$signed)
        $fake=Join-Path $repo '.git\not-a-verifier.sh'
        [IO.File]::WriteAllText($fake,(@('#!/bin/sh','echo unexpected > invoked','exit 0','') -join [char]10))
        foreach ($key in 'gpg.program','gpg.openpgp.program','gpg.x509.program','gpg.ssh.program','gpg.ssh.allowedSignersFile'){
            $null=Invoke-SignatureGit @('config','--local',$key,'.git/not-a-verifier.sh')
        }
        $null=Invoke-SignatureGit @('config','--local','log.showSignature','true')
        $before=Get-SignatureSnapshot
        $info=New-SignatureProcess $exe
        $info.Environment['REVGROVE_DATA_DIR']=$data
        $info.Environment['REVGROVE_TIMINGS']=$timing
        $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        $probe.Start($info,$repo,$true)
        Wait-SignatureEvent 'history-complete'
        Wait-SignatureControl 'details' -Click
        Wait-SignatureEvent 'commit-info-ready'
        Test-SignatureKey $public 'signature-failed'
        Wait-SignatureControl 'commit-1' -Click
        Wait-SignatureEvent 'commit-info-ready' 2
        Test-SignatureKey 'not a key' 'signature-invalid'
        Test-SignatureKey $other 'signature-failed'
        Test-SignatureKey $public 'signature-matched'
        Wait-SignatureControl 'commit-2' -Click
        Wait-SignatureEvent 'commit-info-ready' 3
        Wait-SignatureControl 'signature-openpgp'
        if ((Read-SignatureLayout).Contains('signature-open')) {throw 'An unsupported format exposed SSH verification.'}
        Wait-SignatureControl 'commit-3' -Click
        Wait-SignatureEvent 'commit-info-ready' 4
        Wait-SignatureControl 'signature-unsigned'
        if ((Read-SignatureLayout).Contains('signature-open')) {throw 'An unsigned commit exposed verification.'}
        if ((Get-SignatureSnapshot) -cne $before -or (Invoke-SignatureGit @('status','--porcelain')) -or
            (Test-Path -LiteralPath "$repo\invoked")) {throw 'Checkout changed or a repository program was called.'}
        $events=[RevGroveProbe]::ReadShared($trace)
        if ($events -match '%G[?SK]|not-a-verifier\.sh' -or $events.Contains($public.Split(' ')[1])) {
            throw 'Unexpected signature expansion, repository program or key material in Git arguments.'
        }
        if (Get-ChildItem -LiteralPath $tempDir -Filter 'sg-verify-*') {throw 'Leftover verification directory.'}
        $report.Passed=$true
    } catch {
        $report.Failure=$_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null=$probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) {$report.ExitCode=$probe.Child.ExitCode}
            }
        } finally {$probe.Dispose()}
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report['ExitCode'] -ne 0) {$report.Passed=$false}
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
    }
    if (!$report.Passed){throw "Signature check did not exit normally."}
    Write-Host "PASS $($report.Controls.Count) private desktop signature checks"
}

Test-LocalSignature
