#Requires -Version 7.2
<#
Offline, read-only check of a RevGrove Windows portable package.
No extraction or execution. Use an independently obtained SHA-256 for
identity of the expected bytes. The sidecar by itself is not a signature.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Bundle,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string] $ExpectedSha256,
    [string] $ExpandedRoot
)
Set-StrictMode -Version Latest
$ErrorActionPreference='Stop'
$source=(Get-Item -LiteralPath $Bundle -ErrorAction Stop).FullName

function Read-PackageJson([IO.Compression.ZipArchiveEntry]$Entry) {
    $stream=$Entry.Open()
    try {
        $reader=[IO.StreamReader]::new($stream,[Text.UTF8Encoding]::new($false,$true))
        try { return ($reader.ReadToEnd() | ConvertFrom-Json -AsHashtable -Depth 64 -NoEnumerate) }
        finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}
function Get-PackageDocumentation {
    # The shipped guides use inline Markdown links under the package root
    # or docs/. Resolve only in the case-sensitive archive index. No file,
    # URI, image or external link from the Markdown is opened.
    $pages=0
    $links=0
    foreach ($name in $hashes.Keys) {
        if (!$name.EndsWith('.md',[StringComparison]::OrdinalIgnoreCase)) {continue}
        $pages++
        if ($entries[$name].Length -gt 4MB) {throw "Oversized offline guide $name"}
        $stream=$entries[$name].Open()
        try {
            $reader=[IO.StreamReader]::new($stream,[Text.UTF8Encoding]::new($false,$true))
            try { $md=$reader.ReadToEnd() } finally { $reader.Dispose() }
        } finally { $stream.Dispose() }
        $dir=$name.Substring(0,$name.LastIndexOf('/')+1)
        foreach ($match in [regex]::Matches($md,'\[[^\]\r\n]*\]\(([^)\r\n]*)\)',0,[timespan]::FromSeconds(2))) {
            $ref=$match.Groups[1].Value.Trim('<','>')
            if ($ref -match '^(?:https?://|mailto:|#)') {continue}
            $relative=[Uri]::UnescapeDataString(($ref -split '[?#]',2)[0])
            $parts=[Collections.Generic.List[string]]::new()
            foreach ($part in (($dir+$relative) -split '/')) {
                if ($part -ceq '.') {continue}
                if ($part -ceq '..' -and $parts.Count) { $parts.RemoveAt($parts.Count-1); continue }
                if (!$part -or $part -ceq '..') {throw "Invalid local link in $name"}
                $parts.Add($part)
            }
            if (!$hashes.ContainsKey(($parts -join '/'))) {throw "Broken local link in $name to $relative"}
            $links++
        }
    }
    [ordered]@{Markdown=$pages;LocalLinks=$links}
}
function Get-ExpandedPayload([string]$Location) {
    $paths=[Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
    $base=(Get-Item -LiteralPath $Location -ErrorAction Stop)
    if (!$base.PSIsContainer -or ($base.Attributes -band [IO.FileAttributes]::ReparsePoint)) {throw 'Expected a plain expanded folder'}
    $queue=[Collections.Generic.Stack[string]]::new()
    $queue.Push($base.FullName)
    while ($queue.Count) {
        foreach ($f in Get-ChildItem -LiteralPath $queue.Pop() -Force) {
            if ($f.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Linked item in expanded release $($f.Name)" }
            if ($f.PSIsContainer) { $queue.Push($f.FullName) }
            else { $paths.Add([IO.Path]::GetRelativePath($base.FullName,$f.FullName).Replace('\','/'),$f.FullName) }
        }
    }
    return $paths
}

$prefix='RevGrove-win-x64/'
$entries=[Collections.Generic.Dictionary[string,object]]::new([StringComparer]::OrdinalIgnoreCase)
$hashes=[Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
# Hold one handle for both digest and ZIP traversal. Reopening by name in
# between could accidentally compare different versions of the file.
$inputFile=[IO.File]::OpenRead($source)
$zip=$null
try {
    $digest=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($inputFile))
    if ($ExpectedSha256 -and $digest -ine $ExpectedSha256) {throw 'Unexpected ZIP SHA-256'}
    $sidecar="$source.sha256"
    if (Test-Path -LiteralPath $sidecar -PathType Leaf) {
        $line=[IO.File]::ReadAllText($sidecar).Trim()
        if ($line -notmatch '^([0-9a-fA-F]{64})  ([^/\\\r\n]+)$' -or
            $Matches[2] -cne [IO.Path]::GetFileName($source) -or $Matches[1] -ine $digest) {
            throw 'Wrong digest or ZIP name in .sha256'
        }
    } elseif (!$ExpectedSha256) {
        throw 'Provide the .zip.sha256 file or -ExpectedSha256'
    }
    $inputFile.Position=0
    $zip=[IO.Compression.ZipArchive]::new($inputFile,'Read',$true)
    foreach ($entry in $zip.Entries) {
        if (!$entry.FullName.StartsWith($prefix,[StringComparison]::Ordinal)) {throw 'Unexpected ZIP root'}
        $name=$entry.FullName.Substring($prefix.Length)
        # A portable payload contains only regular files at the root and
        # documentation, two checked icons and notices. Never resolve ZIP paths.
        if ($name -notmatch '^(?:assets/revgrove\.(?:ico|png)|(?:(?:docs|notices)/)?[\p{L}0-9_-][\p{L}0-9_ .-]*[\p{L}0-9_-])$' -or
            !$entries.TryAdd($name,$entry)) {throw "Unsafe or duplicate package entry $name"}
    }
    foreach ($required in 'manifest.json','revgrove.exe','dependencies.json','README.md','THIRD-PARTY.md',
        'assets/revgrove.ico','assets/revgrove.png','LICENSE','NOTICE.md',
        'SourceGit-LICENSE','GPUI-LICENSE-APACHE','demo.cmd','new-window.cmd','read-only.cmd') {
        if (!$entries.ContainsKey($required)) {throw "Missing archive member $required"}
    }
    $meta=Read-PackageJson $entries['manifest.json']
    if ($meta.product -cne 'RevGrove' -or $meta.version -notmatch '^\d+\.\d+\.\d+$' -or $meta.target -cne 'x86_64-pc-windows-msvc' -or
        $meta.cargoLockSha256 -notmatch '^[0-9A-Fa-f]{64}$' -or $meta.rust -notmatch '^\d+\.\d+\.\d+$' -or
        $meta.gpui -notmatch '^\d+\.\d+\.\d+$' -or $meta.fileCount -ne $meta.files.Count -or
        $meta.fileCount+1 -ne $entries.Count) {throw 'Inconsistent portable package manifest'}
    $recorded=[Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
    foreach ($item in $meta.files) {
        if (!$entries.ContainsKey($item.name) -or $item.name -eq 'manifest.json' -or
            $entries[$item.name].Length -ne $item.bytes -or !$recorded.TryAdd($item.name,$item.sha256)) {
            throw "Invalid manifest entry $($item.name)"
        }
    }
    foreach ($name in $entries.Keys) {
        $stream=$entries[$name].Open()
        try { $sha=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)) }
        finally { $stream.Dispose() }
        if ($name -cne 'manifest.json' -and (!$recorded.ContainsKey($name) -or $sha -ine $recorded[$name])) {
            throw "Wrong package member hash $name"
        }
        $hashes.Add($name,$sha)
    }
    $guides=Get-PackageDocumentation
    $packages=Read-PackageJson $entries['dependencies.json']
    if ($packages.Count -ne $meta.resolvedExternalPackages) {throw 'Inconsistent dependency count'}
    $notices=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $missing=[Collections.Generic.List[string]]::new()
    foreach ($pkg in $packages) {
        if (!$pkg.files.Count) { $missing.Add("$($pkg.name) $($pkg.version)") }
        foreach ($file in $pkg.files) {
            if ($file -cnotmatch '^notices/([0-9A-F]{64})\.txt$' -or
                !$hashes.ContainsKey($file) -or $hashes[$file] -cne $Matches[1]) {
                throw "Invalid notice for $($pkg.name)"
            }
            $null=$notices.Add($file)
        }
    }
    if ($notices.Count -ne $meta.noticeFiles -or
        @($entries.Keys | Where-Object { $_.StartsWith('notices/') }).Count -ne $notices.Count -or
        ($missing.ToArray() -join '|') -cne ($meta.withoutSeparateNotices -join '|')) {
        throw 'Inconsistent package notice inventory'
    }
    foreach ($crate in 'gpui','gpui_platform') {
        if (@($packages | Where-Object { $_.name -ceq $crate -and $_.version -ceq $meta.gpui }).Count -ne 1) {
            throw "Unexpected version of $crate"
        }
    }
} finally {
    if ($null -ne $zip) { $zip.Dispose() }
    $inputFile.Dispose()
}

if ($ExpandedRoot) {
    $files=Get-ExpandedPayload $ExpandedRoot
    if ($files.Count -ne $hashes.Count) {throw 'Expanded file count differs from ZIP'}
    foreach ($name in $hashes.Keys) {
        if (!$files.ContainsKey($name) -or (Get-FileHash -LiteralPath $files[$name]).Hash -cne $hashes[$name]) {
            throw "Expanded file differs from ZIP $name"
        }
    }
    $versionInfo=(Get-Item -LiteralPath $files['revgrove.exe']).VersionInfo
    if ($versionInfo.ProductName -cne 'RevGrove' -or $versionInfo.OriginalFilename -cne 'revgrove.exe') {
        throw 'Unexpected executable identity.'
    }
    $ver=$versionInfo.ProductVersion
    if ($ver -cne $meta.version) { throw 'Windows file version differs from the manifest' }
}
[pscustomobject]@{
    Passed=$true
    Version=$meta.version
    Target=$meta.target
    Rust=$meta.rust
    GPUI=$meta.gpui
    CargoLockSha256=$meta.cargoLockSha256
    ExpandedChecked=[bool]$ExpandedRoot
    Members=$entries.Count
    Documentation=$guides
    Packages=$packages.Count
    Notices=$notices.Count
    WithoutSeparateNotices=$missing.ToArray()
    ExeSha256=$hashes['revgrove.exe']
    ZipSha256=$digest
}
