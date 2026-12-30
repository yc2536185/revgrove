#Requires -Version 7.2
# Shared by the launchers and the read-only evidence checks. A migration
# fixture predates verified_root. An adjacent release has a different job.
function Get-SgPreviousVersion([string]$Version) {
    if ($Version -cnotmatch '^\d+\.\d+\.\d+$') {throw "Invalid release version $Version"}
    $v=[version]$Version
    if ($v.Build -gt 0) {return "$($v.Major).$($v.Minor).$($v.Build-1)"}
    switch ($Version) {
        '0.3.0' {return '0.2.0'}
        '0.4.0' {return '0.3.0'}
        default {throw "Specify the predecessor for the new release series $Version"}
    }
}

function Get-SgReleaseDigest([string]$Version) {
    # Executable hashes used only by opt-in compatibility tests. The first
    # public RevGrove build is 0.4.4. Older pins belong to the predecessor.
    switch ($Version) {
        '0.2.0' {return 'FBC35900D924EEA47AF03CD2670EF89804E5BD83405BBA365344E6688E0D129B'}
        '0.3.0' {return 'F15BFA3F49CA465CBF980BB6163F03BE4A6174E86751FC1320D86563460A0286'}
        '0.4.0' {return '5A007E5DC681A5F7CE6208608E10213B2724891B928D1D41F3F95F0ADA916BE7'}
        '0.4.1' {return '5381E7A762A9EFA58F1CC0754606BC674EC18B0B200B0AF5D6D7F73A728C45B6'}
        '0.4.2' {return '3428D0CB1032DFA3E45F933CD31C6B0829ACDD20AFD837616796363CBEED5506'}
        '0.4.3' {return '3F1F6C5CF44587A74CA11E4971CF03F2FCFE536D1AF1B1677DB973F11A5AD0FF'}
        '0.4.4' {return '560BD75C5310647913BBC28F666ED14EA726567D986133B136556F1DD1F2B226'}
    }
    # For later patches use the preceding release's checked-in evidence.
    # Never infer trust from the executable's version or a sidecar in dist.
    if ($Version -cnotmatch '^\d+\.\d+\.\d+$' -or [version]$Version -lt [version]'0.4.1') {
        throw "Unknown local release $Version"
    }
    $file=Join-Path $PSScriptRoot "..\docs\verification-$Version.json"
    $proof=Get-Content -Raw -Encoding utf8 -LiteralPath $file | ConvertFrom-Json -AsHashtable -Depth 80
    $release=$proof.Release
    if ($release.Version -cne $Version -or $release.Target -cne 'x86_64-pc-windows-msvc' -or
        ![object]::Equals($true,$release.Passed) -or ![object]::Equals($true,$release.ExpandedChecked) -or
        ![object]::Equals($true,$proof.IndependentZipMatches) -or ![object]::Equals($true,$proof.BaselineUnchanged) -or
        $proof.IsolatedRehearsal -cne 'AutomatedChecksPassed' -or
        $release.ExeSha256 -cnotmatch '^[A-F0-9]{64}$') {throw "Unverified local release $Version"}
    $release.ExeSha256
}

function Assert-SgReleaseImage([string]$Path,[string]$Version) {
    $expected=Get-SgReleaseDigest $Version
    $image=Get-Item -LiteralPath $Path
    if ($image.VersionInfo.ProductVersion -cne $Version -or
        (Get-FileHash -LiteralPath $image.FullName).Hash -cne $expected) {
        throw "Expected the verified local v$Version executable"
    }
    $expected
}

function Get-SgPreviousImage([string]$Version,[string]$Path) {
    $previous=Get-SgPreviousVersion $Version
    if (!$Path -and [version]$previous -lt [version]'0.4.4') {
        throw "Supply -PreviousExe pointing to a verified SourceGit Rust v$previous executable."
    }
    if (!$Path) {$Path=Join-Path $PSScriptRoot "..\dist\v$previous\RevGrove-win-x64\revgrove.exe"}
    $full=(Resolve-Path -LiteralPath $Path).ProviderPath
    $sha=Assert-SgReleaseImage $full $previous
    [pscustomobject]@{Path=$full;Version=$previous;SHA256=$sha}
}

function Get-SgProfileInputs {
    $files=[ordered]@{}
    foreach ($name in 'profile-compat-smoke.ps1','release-baselines.ps1','ui-inspect.ps1','WindowProbe.cs','env.ps1') {
        $files["scripts/$name"]=(Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $name)).Hash
    }
    $files
}
