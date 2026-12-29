# Shared by the live stress run and the independent release reader.
function Assert-RgStressEvents([string]$Path,[int]$Expected) {
    $stream=[IO.File]::ReadAllText($Path,[Text.UTF8Encoding]::new($false,$true))
    if (!$stream.EndsWith([string][char]10)) {throw 'Incomplete final event.'}
    $bad=[regex]::Matches($stream,'(?m)\t(write-|error |checkout-unavailable)')
    if ($bad.Count) {throw "Session trace contains $($bad.Count) error or write events."}
    $selected=[regex]::Matches($stream,'(?m)\tpalette-open-worktree\r?$').Count
    $evicted=[regex]::Matches($stream,'(?m)\ttab-evicted\r?$').Count
    $resumed=[regex]::Matches($stream,'(?m)\ttab-resumed\r?$').Count
    if ($selected -ne $Expected -or !$evicted -or !$resumed) {throw 'Missing cache travel or incorrect visit count.'}
    [ordered]@{EventsSHA256=(Get-FileHash -LiteralPath $Path).Hash;Selections=$selected;Evictions=$evicted;Resumes=$resumed}
}
