#Requires -Version 7.2
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Bundle)
# Corrupt disposable copies only. The supplied release and its expanded
# directory are opened only by the read-only verifier, never by update mode.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$verify=Join-Path $PSScriptRoot 'verify-package.ps1'
$source=(Resolve-Path -LiteralPath $Bundle).Path
$base=& $verify -Bundle $source
$root=Join-Path (Split-Path -Parent $PSScriptRoot) ('.local\package-smoke\'+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $root
Write-Host "Artifacts $root"
$prefix='RevGrove-win-x64/'
$checked=[Collections.Generic.List[string]]::new()
function Test-PackageRefusal([string]$Label,[string]$Reason,[scriptblock]$Check) {
    try { $null=& $Check }
    catch {
        if (!$_.Exception.Message.Contains($Reason)) {throw}
        $checked.Add($Label)
        return
    }
    throw "Unexpected acceptance of $Label"
}
function New-PackageVariant([string]$Name,[scriptblock]$Change) {
    $out=Join-Path $root "$Name.zip"
    # Never request exclusive read-write access to a just-created archive.
    # Local scanners can still hold an open handle to a new ZIP.
    $buffer=[IO.MemoryStream]::new()
    try {
        $bytes=[IO.File]::ReadAllBytes($source)
        $buffer.Write($bytes,0,$bytes.Length)
        $buffer.Position=0
        $zip=[IO.Compression.ZipArchive]::new($buffer,'Update',$true)
        try { $null=& $Change $zip } finally { $zip.Dispose() }
        [IO.File]::WriteAllBytes($out,$buffer.ToArray())
    } finally {$buffer.Dispose()}
    return $out
}
$wrong=if ($base.ZipSha256.StartsWith('0')) {'1'*64} else {'0'*64}
Test-PackageRefusal 'wrong trusted digest' 'Unexpected ZIP SHA-256' { & $verify -Bundle $source -ExpectedSha256 $wrong }
$copy=Join-Path $root 'sidecar.zip'
[IO.File]::Copy($source,$copy,$false)
[IO.File]::WriteAllText("$copy.sha256","$($base.ZipSha256)  another-name.zip")
Test-PackageRefusal 'wrong sidecar' 'Wrong digest or ZIP name' { & $verify -Bundle $copy }
$missing=New-PackageVariant 'missing' {param($zip) $zip.GetEntry($prefix+'demo.cmd').Delete()}
Test-PackageRefusal 'missing launcher' 'Missing archive member' { & $verify -Bundle $missing -ExpectedSha256 (Get-FileHash $missing).Hash }
$duplicate=New-PackageVariant 'duplicate' {param($zip) $zip.CreateEntry($prefix+'readme.md')}
Test-PackageRefusal 'case-insensitive duplicate' 'Unsafe or duplicate' { & $verify -Bundle $duplicate -ExpectedSha256 (Get-FileHash $duplicate).Hash }
$altered=New-PackageVariant 'altered' {
    param($zip)
    $entry=$zip.GetEntry($prefix+'README.md')
    $stream=$entry.Open()
    try { $first=$stream.ReadByte();$stream.Position=0;$stream.WriteByte($first -bxor 1) }
    finally {$stream.Dispose()}
}
Test-PackageRefusal 'same-size change' 'Wrong package member hash' { & $verify -Bundle $altered -ExpectedSha256 (Get-FileHash $altered).Hash }
# A correctly rehashed package can still lack a page linked from the guide.
# Rebuild only the README and its manifest in a disposable in-memory copy.
$dangling=New-PackageVariant 'dangling' {
    param($zip)
    $entry=$zip.GetEntry($prefix+'README.md')
    $stream=$entry.Open()
    try {
        $stream.Position=$stream.Length
        $extra=[Text.Encoding]::UTF8.GetBytes("[offline guide](docs/missing-fixture-617387.md)")
        $stream.Write($extra,0,$extra.Length)
        $stream.Position=0
        $updated=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream))
        $length=$stream.Length
    } finally { $stream.Dispose() }
    $manifest=$zip.GetEntry($prefix+'manifest.json').Open()
    try {
        $reader=[IO.StreamReader]::new($manifest,[Text.Encoding]::UTF8,$true,4096,$true)
        try { $meta=$reader.ReadToEnd() | ConvertFrom-Json -AsHashtable -Depth 64 }
        finally { $reader.Dispose() }
        $row=$meta.files | Where-Object { $_.name -ceq 'README.md' }
        $row.bytes=$length
        $row.sha256=$updated
        $data=[Text.Encoding]::UTF8.GetBytes(($meta | ConvertTo-Json -Depth 64))
        $manifest.SetLength(0)
        $manifest.Position=0
        $manifest.Write($data,0,$data.Length)
    } finally { $manifest.Dispose() }
}
Test-PackageRefusal 'missing linked guide' 'Broken local link in README.md' { & $verify -Bundle $dangling -ExpectedSha256 (Get-FileHash $dangling).Hash }
# Only expand the original, verified package, never any mutation.
$unpack=Join-Path $root 'extracted'
[IO.Compression.ZipFile]::ExtractToDirectory($source,$unpack)
$folder=Join-Path $unpack $prefix
$valid=& $verify -Bundle $source -ExpandedRoot $folder -ExpectedSha256 $base.ZipSha256
if (!$valid.ExpandedChecked) {throw 'Expanded package did not pass'}
[IO.File]::AppendAllText((Join-Path $folder 'README.md'),'fixture')
Test-PackageRefusal 'expanded content changed' 'Expanded file differs' { & $verify -Bundle $source -ExpandedRoot $folder }
[IO.File]::WriteAllText((Join-Path $folder 'extra.txt'),'fixture')
Test-PackageRefusal 'unlisted expanded file' 'Expanded file count differs' { & $verify -Bundle $source -ExpandedRoot $folder }
if ((Get-FileHash $source).Hash -cne $base.ZipSha256) {throw 'Source ZIP changed'}
[ordered]@{ Original=$base; Rejected=$checked; Passed=$true } | ConvertTo-Json -Depth 8 |
    Set-Content -LiteralPath (Join-Path $root 'results.json') -Encoding utf8NoBOM
Write-Host "PASS source package, extracted copy and $($checked.Count) negative checks"
