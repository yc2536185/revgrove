#Requires -Version 7.2
# Recheck one frozen history by linking the three libraries from an existing
# Windows Release build. All checkout operations occur in a fresh local clone.
[CmdletBinding()]
param(
    [string] $Original=(Join-Path $PSScriptRoot '..\..\..\SourceGit'),
    [string] $BuildRoot=(Join-Path $PSScriptRoot '..\..\target'),
    [string] $ScratchRoot=(Join-Path $PSScriptRoot '..\..\.local\reference-history'),
    [ValidatePattern('^[0-9A-Fa-f]{64}$')][string] $ExpectedExeSha256,
    [switch] $FullDiff
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) {throw 'The reference replay requires Windows.'}
$pre=[Environment]::GetEnvironmentVariables('Process')
$project=(Resolve-Path -LiteralPath "$PSScriptRoot\..\..").ProviderPath
$source=(Resolve-Path -LiteralPath $Original).ProviderPath
$artifacts=(Resolve-Path -LiteralPath $BuildRoot).ProviderPath
$scratch=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ScratchRoot)
$head='50d7101d461be04c6871f8fbe9a2ed53c7633689'
Push-Location -LiteralPath $project
try {
    . "$project\scripts\env.ps1"
    $git=Join-Path $sgTools 'git\cmd\git.exe'
    $env:REVGROVE_REPLAY_GIT=$git
    $env:GIT_ATTR_NOSYSTEM='1'
    $env:GIT_OPTIONAL_LOCKS='0'
    $env:LC_ALL='C'
    $tools=Get-Content -LiteralPath "$artifacts\toolchain.json" -Raw | ConvertFrom-Json
    if ($tools.lockSha256 -cne (Get-FileHash -LiteralPath "$project\Cargo.lock").Hash -or
        $tools.rustc -cne (& rustc.exe --version) -or $tools.git -cne (& $git --version)) {
        throw 'Build lock, compiler or Git version mismatch.'
    }
    $binary=Join-Path $artifacts 'release\revgrove.exe'
    $sha=(Get-FileHash -LiteralPath $binary).Hash
    if ($ExpectedExeSha256 -and $sha -ne $ExpectedExeSha256) {throw 'Unexpected release executable.'}
    $oid=& $git -C $source rev-parse --verify 'refs/tags/v2026.26^{commit}'
    if ($LASTEXITCODE -or $oid -cne $head) {throw 'Expected the official SourceGit v2026.26 tag.'}

    $dir=Join-Path $scratch ([guid]::NewGuid().ToString('N'))
    $null=New-Item -ItemType Directory -Path $dir
    Write-Host "Artifacts $dir"
    $repo=Join-Path $dir 'source'
    $env:GIT_TEMPLATE_DIR=Join-Path $dir 'empty'
    $null=New-Item -ItemType Directory -Path $env:GIT_TEMPLATE_DIR
    & $git clone --quiet --local --no-checkout --no-hardlinks --no-recurse-submodules -- $source $repo
    if ($LASTEXITCODE) {throw 'Could not clone the reference into the private directory.'}
    & $git -C $repo remote set-url origin (Join-Path $dir 'offline')
    if ($LASTEXITCODE -or (Test-Path -LiteralPath "$repo\.git\objects\info\alternates")) {
        throw 'Reference clone is not isolated.'
    }
    # Check out the peeled commit explicitly. The release tag is annotated.
    & $git -c core.longpaths=true -C $repo checkout --quiet --detach $head --
    if ($LASTEXITCODE -or (& $git -C $repo rev-parse HEAD) -cne $head) {throw 'Incorrect reference commit.'}
    $index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash

    # Cargo may keep each package in its own output directory. A response
    # file also handles a command line over the Windows limit and spaced paths.
    $deps=Get-ChildItem -LiteralPath "$artifacts\release" -File -Recurse |
        Where-Object { $_.Extension -in '.rlib','.dll' }
    $driver=Join-Path $dir 'reference-history.exe'
    $flags=@('--edition=2024','-D','warnings','-C','opt-level=1','-C',"linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER")
    $libraries=[ordered]@{}
    foreach ($name in 'revgrove_git','revgrove_graph','revgrove_diff') {
        $rlib=@($deps | Where-Object { $_.Name -clike "lib$name-*.rlib" })
        if ($rlib.Count -ne 1) {throw "Expected exactly one $name rlib. Select a dedicated Release build directory."}
        $libraries[$name]=(Get-FileHash -LiteralPath $rlib[0].FullName).Hash
        $flags+=@('--extern',"$name=$($rlib[0].FullName)")
    }
    foreach ($folder in ($deps.Directory.FullName | Sort-Object -Unique)) {
        $flags+="-Ldependency=$folder"
    }
    $response=Join-Path $dir 'args.txt'
    [IO.File]::WriteAllLines($response,[string[]]$flags,[Text.UTF8Encoding]::new($false))
    $program=Join-Path $PSScriptRoot 'main.rs'
    & rustc.exe "@$response" $program -o $driver
    if ($LASTEXITCODE) {throw 'Could not link the reference replay driver.'}

    Set-Location -LiteralPath $repo
    $log=Join-Path $dir 'replay.log'
    & $driver | Tee-Object -FilePath $log
    if ($LASTEXITCODE) {throw 'Reference history or patch verification failed.'}
    if ((Get-FileHash -LiteralPath "$repo\.git\index").Hash -cne $index -or
        (Get-FileHash -LiteralPath $binary).Hash -cne $sha) {throw 'Index or program changed.'}
    $record=[ordered]@{
        Passed=$true
        Head=$head
        ExecutableSha256=$sha
        CargoLockSha256=$tools.lockSha256
        Libraries=$libraries
        DriverSourceSha256=(Get-FileHash -LiteralPath $program).Hash
        LogSha256=(Get-FileHash -LiteralPath $log).Hash
        IndexUnchanged=$true
        Summary=@(Get-Content -LiteralPath $log | Where-Object {$_ -cmatch '^(GRAPH|DIFF) '})
    }
    if ($record.Summary.Count -ne 4) {throw 'Incomplete reference replay.'}
    $record | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$dir\results.json" -Encoding utf8NoBOM
    Write-Host 'PASS isolated reference graph, patches and index'

    if ($FullDiff) {
        # Compile in the project so rustup still honors rust-toolchain.toml.
        # Do not change the default replay log, report or comparison contract.
        $fullSource=Join-Path $PSScriptRoot 'full_diff.rs'
        $fullDriver=Join-Path $dir 'full-diff.exe'
        $fullLog=Join-Path $dir 'full-diff.log'
        Push-Location -LiteralPath $project
        try {
            & rustc.exe "@$response" $fullSource -o $fullDriver
            if ($LASTEXITCODE) {throw 'Could not link the supplemental Diff driver.'}
        } finally { Pop-Location }
        $refs=@(& $git -C $repo show-ref)
        if ($LASTEXITCODE) {throw 'Could not read the initial reference list.'}
        $code=-1
        try {
            & $fullDriver > $fullLog
            $code=$LASTEXITCODE
        } finally {
            $observed=& $git -C $repo rev-parse --verify HEAD
            if ($LASTEXITCODE -or $observed -cne $head) {throw 'Full Diff changed HEAD or lost the checkout.'}
            if ((Get-FileHash -LiteralPath "$repo\.git\index").Hash -cne $index -or
                (Get-FileHash -LiteralPath $binary).Hash -cne $sha) {throw 'Full Diff index or release binary changed.'}
            $after=@(& $git -C $repo show-ref)
            if ($LASTEXITCODE -or ($refs -join "`n") -cne ($after -join "`n")) {throw 'Full Diff references changed.'}
            $changes=@(& $git -C $repo status --porcelain=v1)
            if ($LASTEXITCODE -or $changes.Count) {throw 'Full Diff workspace is no longer clean.'}
        }
        if ($code -ne 0) {throw "Full Diff exited $code. See the failing commit and $fullLog."}
        $summary=@(Get-Content -LiteralPath $fullLog | Where-Object {$_ -cnotmatch '^PATCH '})
        if ($summary.Count -ne 4 -or $summary[-1] -cne 'PASS v2026.26 all commits / first-parent patches / raw blobs / numstat / split rows') {
            throw 'Incomplete supplemental Diff report.'
        }
        $profiles='u3','u0','u5-cr'
        for ($i=0; $i -lt $profiles.Count; $i++) {
            if (!$summary[$i].StartsWith("FULL profile=$($profiles[$i]) commits=6166 merges=356 ",[StringComparison]::Ordinal)) {
                throw 'Wrong coverage in supplemental Diff report.'
            }
        }
        [ordered]@{
            Passed=$true
            Head=$head
            ExecutableSha256=$sha
            CargoLockSha256=$tools.lockSha256
            DiffLibrarySha256=$libraries['revgrove_diff']
            DriverSourceSha256=(Get-FileHash -LiteralPath $fullSource).Hash
            ParentListSha256=(Get-FileHash -LiteralPath "$dir\full-diff-parents.txt").Hash
            LogSha256=(Get-FileHash -LiteralPath $fullLog).Hash
            IndexUnchanged=$true
            RefsUnchanged=$true
            WorktreeClean=$true
            Summary=$summary[0..2]
        } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$dir\full-diff.json" -Encoding utf8NoBOM
        $summary | Write-Host
    }
} finally {
    Pop-Location
    foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
        if (!$pre.Contains($key)) { [Environment]::SetEnvironmentVariable($key,[NullString]::Value,'Process') }
    }
    foreach ($key in $pre.Keys) { [Environment]::SetEnvironmentVariable($key,$pre[$key],'Process') }
}
