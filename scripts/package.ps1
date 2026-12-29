#Requires -Version 7.2
<#
Called from build.ps1 after a locked, non-diagnostic Windows build.
Make a versioned payload, enumerate local dependency notices, and re-read
every compressed member to verify the bytes before publishing the ZIP.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Target,
    [switch]$Separate
)
Set-StrictMode -Version Latest
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot
$exeFile=Get-Item -LiteralPath $Exe
$version=$exeFile.VersionInfo.ProductVersion
if ($version -notmatch '^\d+\.\d+\.\d+$' -or $exeFile.Name -ne 'revgrove.exe') {throw 'Not a versioned Windows application'}
if ($env:REVGROVE_CANDIDATE -eq '1') {throw 'Cannot package a candidate as a baseline release'}
$meta=& "$env:CARGO_HOME\bin\cargo.exe" metadata --offline --locked --format-version 1 --filter-platform $Target
if ($LASTEXITCODE) {throw 'Cannot read locked Cargo metadata'}
$packages=($meta|ConvertFrom-Json -Depth 80 -AsHashtable).packages
$app=$packages|Where-Object {$_.name -eq 'revgrove'}
if (!$app -or $version -cne $app.version) {throw "Mismatched version ($version)"}
$manifest=Get-Content "$root\scripts\tools.lock.json" -Raw | ConvertFrom-Json -AsHashtable
$base=if ($Separate) {Join-Path $root 'dist\independent'}else{Join-Path $root 'dist'}
$base=Join-Path $base "v$version"
$folder='RevGrove-win-x64'
$dest=Join-Path $base $folder
$bundle=Join-Path $base "RevGrove-v$version-win-x64.zip"
$files=[Collections.Generic.List[string]]::new()
$null=New-Item -ItemType Directory -Path $dest -Force
function Add-ReleaseFile([string]$Name,[string]$From) {
    $out=Join-Path $dest $Name
    $null=New-Item -ItemType Directory -Force (Split-Path $out)
    if (Test-Path -LiteralPath $out) {
        $old=Get-Item -LiteralPath $out
        if ($old.PSIsContainer -or $old.Attributes -band [IO.FileAttributes]::ReparsePoint) {throw "Unexpected output item $Name"}
    }
    Copy-Item -LiteralPath $From -Destination $out -Force
    $files.Add($Name.Replace('\','/'))
}
Add-ReleaseFile 'revgrove.exe' $exeFile.FullName
& "$PSScriptRoot\brand-assets.ps1" -Exe $exeFile.FullName | Out-Null
foreach ($asset in 'revgrove.ico','revgrove.png') {Add-ReleaseFile "assets/$asset" "$root\assets\$asset"}
Add-ReleaseFile 'NOTICE.md' "$root\NOTICE.md"
Add-ReleaseFile 'LICENSE' "$root\LICENSE"
Add-ReleaseFile 'README.md' "$root\README.md"
foreach ($launcher in 'read-only.cmd','new-window.cmd','demo.cmd') {Add-ReleaseFile $launcher "$PSScriptRoot\$launcher"}
foreach ($doc in (Get-ChildItem -LiteralPath "$root\docs" -File|Sort-Object Name)) {
    # Do not include locally generated verification data.
    if ($doc.Name -match '^(?:handoff|verification|performance)-') {continue}
    if ($doc.Extension -in '.md','.txt' -or $doc.Name -in 'GPUI-LICENSE-APACHE','SourceGit-LICENSE') {
        Add-ReleaseFile "docs/$($doc.Name)" $doc.FullName
    }
}
foreach ($license in 'GPUI-LICENSE-APACHE','SourceGit-LICENSE','THIRD-PARTY.md') {Add-ReleaseFile $license "$root\docs\$license"}

# Ship all plain-text license, copyright and notice files included at the
# root of each resolved crate. Preserve bytes, deduplicate by SHA-256, and
# record crates without a separate text file for manual review.
$supplements=Get-Content -Raw -LiteralPath "$root\docs\third-party\sources.json"|ConvertFrom-Json -AsHashtable
$inventory=[Collections.Generic.List[object]]::new()
$contents=[Collections.Generic.Dictionary[string,string]]::new()
foreach ($crate in ($packages|Where-Object {$_.source}|Sort-Object name,version)) {
    $crateRoot=Split-Path $crate.manifest_path
    $names=[Collections.Generic.List[string]]::new()
    $candidateFiles=@(Get-ChildItem -LiteralPath $crateRoot -File|Where-Object {$_.Name -match '^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICEN[CS]E)([-_. ].*)?$'})
    $declared=$crate.license_file
    if ($declared) {
        $chosen=if ([IO.Path]::IsPathFullyQualified($declared)) {$declared}else{Join-Path $crateRoot $declared}
        if ([IO.Path]::GetRelativePath($crateRoot,$chosen) -notmatch '^\.\.' -and (Test-Path -LiteralPath $chosen -PathType Leaf)) {
            $candidateFiles+=Get-Item -LiteralPath $chosen
        }
    }
    foreach ($source in ($candidateFiles|Sort-Object FullName -Unique)) {
        if ($source.Attributes -band [IO.FileAttributes]::ReparsePoint -or $source.Length -gt 2MB) {continue}
        $bytes=[IO.File]::ReadAllBytes($source.FullName)
        if ($bytes -contains [byte]0) { continue }
        $digest=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
        if (!$contents.ContainsKey($digest)) {
            $logical="notices/$digest.txt"
            Add-ReleaseFile $logical $source.FullName
            $contents.Add($digest,$logical)
        }
        $names.Add($contents[$digest])
    }
    $extra=$supplements["$($crate.name) $($crate.version)"]
    $origin=$null
    if (!$names.Count -and $extra) {
        $origin=$extra.source
        if ($extra.Contains('file')) {
            if ($extra.file -notmatch '^[a-zA-Z0-9_-]+\.txt$') {throw 'Invalid supplemental notice name'}
            $from=Join-Path "$root\docs\third-party" $extra.file
            $digest=(Get-FileHash -LiteralPath $from).Hash
            if ($digest -cne $extra.sha256) {throw "Supplemental notice mismatch for $($crate.name)"}
            if (!$contents.ContainsKey($digest)) {
                $logical="notices/$digest.txt"
                Add-ReleaseFile $logical $from
                $contents.Add($digest,$logical)
            }
            $names.Add($contents[$digest])
        }
    }
    $inventory.Add([ordered]@{name=$crate.name;version=$crate.version;license=$crate.license;files=@($names|Sort-Object -Unique);supplement=$origin})
}
[IO.File]::WriteAllText("$dest\dependencies.json", (ConvertTo-Json -InputObject $inventory.ToArray() -Depth 7))
$files.Add('dependencies.json')
$records=foreach ($name in ($files|Sort-Object)) {
    $path=Join-Path $dest $name
    [ordered]@{name=$name;bytes=(Get-Item -LiteralPath $path).Length;sha256=(Get-FileHash -LiteralPath $path).Hash}
}
$info=[ordered]@{
    product='RevGrove'
    version=$version
    target=$Target
    rust=$manifest.rust.version
    gpui=($packages|Where-Object {$_.name -eq 'gpui'}).version
    cargoLockSha256=(Get-FileHash -LiteralPath "$root\Cargo.lock").Hash
    fileCount=$files.Count
    resolvedExternalPackages=$inventory.Count
    noticeFiles=$contents.Count
    withoutSeparateNotices=@($inventory|Where-Object {!$_.files.Count}|ForEach-Object {"$($_.name) $($_.version)"})
    files=@($records)
}
[IO.File]::WriteAllText("$dest\manifest.json", ($info|ConvertTo-Json -Depth 8))
$files.Add('manifest.json')
$temporary="$bundle.$([guid]::NewGuid().ToString('N')).tmp"
$zip=[IO.Compression.ZipFile]::Open($temporary,'Create')
try {
    foreach ($name in ($files|Sort-Object)) {
        $entry=$zip.CreateEntry("$folder/$name",[IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime=[DateTimeOffset]::new(2000,1,1,0,0,0,[TimeSpan]::Zero)
        $output=$entry.Open()
        try {
            $inputStream=[IO.File]::OpenRead((Join-Path $dest $name))
            try {$inputStream.CopyTo($output)} finally {$inputStream.Dispose()}
        } finally {$output.Dispose()}
    }
} finally {$zip.Dispose()}
$zip=[IO.Compression.ZipFile]::OpenRead($temporary)
try {
    if ($zip.Entries.Count -ne $files.Count) {throw 'Unexpected ZIP entry count'}
    foreach ($name in $files) {
        $entry=$zip.GetEntry("$folder/$name")
        if (!$entry) {throw "Missing ZIP entry $name"}
        $stream=$entry.Open()
        try {$actual=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream))}
        finally {$stream.Dispose()}
        if ($actual -cne (Get-FileHash -LiteralPath (Join-Path $dest $name)).Hash) {throw "ZIP mismatch $name"}
    }
} finally {$zip.Dispose()}
# Validate offline links and metadata before replacing the last usable ZIP.
# The final pass below also verifies the published name and checksum file.
$hash=(Get-FileHash -LiteralPath $temporary).Hash
$pending=& "$PSScriptRoot\verify-package.ps1" -Bundle $temporary -ExpectedSha256 $hash -ExpandedRoot $dest
if (!$pending.Passed -or $pending.CargoLockSha256 -cne $info.cargoLockSha256) {throw 'Unexpected pending package metadata'}
[IO.File]::Move($temporary,$bundle,$true)
[IO.File]::WriteAllText("$bundle.sha256","$hash  $([IO.Path]::GetFileName($bundle))"+[Environment]::NewLine)
$verified=& "$PSScriptRoot\verify-package.ps1" -Bundle $bundle -ExpectedSha256 $hash -ExpandedRoot $dest
if (!$verified.Passed -or $verified.CargoLockSha256 -cne $info.cargoLockSha256) {throw 'Unexpected release package metadata'}
Write-Host "Verified $($files.Count) ZIP entries, $($inventory.Count) resolved packages, $($contents.Count) notice files."
Get-FileHash -LiteralPath "$dest\revgrove.exe",$bundle | Format-List
