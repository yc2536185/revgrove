#Requires -Version 7.2
# One definition for execution and release reconciliation. No process launch,
# environment access or filesystem writes during enumeration.
[CmdletBinding()]
param([string]$GitWithLfs,[string]$PreviousExe,[switch]$Legacy)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$known=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
function Add-WindowCase([string]$Group,[string]$Name,[hashtable]$Flags=@{},[string]$Label=$Name) {
    if (!$known.Add($Label)) {throw "Repeated case $Label"}
    $path=Join-Path $PSScriptRoot "$Name-smoke.ps1"
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) {throw "Missing test $path"}
    [pscustomobject]@{Group=$Group;Label=$Label;Script=$path;Flags=$Flags}
}
Add-WindowCase Desktop 'ui' @{LongPath=$true;CommitMessage=$true} 'ui-chinese-commit'
foreach ($name in 'welcome','responsive','preferences','instance','activity','readonly') {Add-WindowCase Desktop $name}
foreach ($name in 'workspace','workspace-batch','migration','tab-cache','ref-browser','worktree') {Add-WindowCase Workspace $name}
Add-WindowCase Workspace 'workspace-scale' @{SwitchSamples=6}
if ($PreviousExe) { Add-WindowCase Workspace 'profile-compat' @{PreviousExe=$PreviousExe} }
if (!$Legacy) {
    Add-WindowCase Desktop 'desktop-input'
    Add-WindowCase Desktop 'desktop-navigation'
    Add-WindowCase Desktop 'function-keys'
    Add-WindowCase Desktop 'session-exit'
    Add-WindowCase Desktop 'snapshot-window'
    Add-WindowCase History 'history-focus'
    Add-WindowCase History 'quick-id'
    Add-WindowCase History 'history-neighbours'
    Add-WindowCase History 'history-page' @{Case='Ordinary'}
    Add-WindowCase History 'history-page' @{Case='ReadOnly'} 'history-page-readonly'
    Add-WindowCase History 'history-marks' @{Case='Ordinary'}
    Add-WindowCase History 'history-marks' @{Case='ReadOnly'} 'history-marks-readonly'
    Add-WindowCase History 'history-reveal' @{Case='Ordinary'}
    Add-WindowCase History 'history-reveal' @{Case='ReadOnly'} 'history-reveal-readonly'
    Add-WindowCase History 'history-double'
    Add-WindowCase Workspace 'workspace-resume'
    Add-WindowCase Workspace 'workspace-tabs'
    Add-WindowCase Workspace 'workspace-tabs' @{ReadOnly=$true} 'workspace-tabs-readonly'
    Add-WindowCase Workspace 'tab-order'
    Add-WindowCase Workspace 'tab-order' @{ReadOnly=$true} 'tab-order-readonly'
    Add-WindowCase Workspace 'sidebar-gestures'
    Add-WindowCase Workspace 'branch-double'
    Add-WindowCase Workspace 'branch-double' @{ReadOnly=$true} 'branch-double-readonly'
    Add-WindowCase Workspace 'workspace-refresh'
    Add-WindowCase Workspace 'worktree-path'
    Add-WindowCase Workspace 'worktree-filters'
    Add-WindowCase Workspace 'worktree-filters' @{ReadOnly=$true} 'worktree-filters-readonly'
    Add-WindowCase Workspace 'worktree-sort'
    Add-WindowCase Workspace 'worktree-sort' @{ReadOnly=$true} 'worktree-sort-readonly'
    Add-WindowCase Desktop 'folder-editor'
    Add-WindowCase Desktop 'catalog-tools'
    Add-WindowCase Workspace 'workspace-transfer'
    Add-WindowCase Workspace 'workspace-relink'
    Add-WindowCase Workspace 'catalog-register'
    Add-WindowCase Workspace 'pinned-branches'
    Add-WindowCase Workspace 'branch-distance'
    Add-WindowCase Workspace 'branch-distance' @{ReadOnly=$true} 'branch-distance-readonly'
    Add-WindowCase History 'comparison-pages'
    Add-WindowCase History 'comparison-pages' @{Narrow=$true} 'comparison-pages-narrow'
    Add-WindowCase Diff 'file-pair-patch'
    Add-WindowCase Diff 'file-pair-patch' @{ReadOnly=$true} 'file-pair-patch-readonly'
    Add-WindowCase Diff 'diff-profile'
    Add-WindowCase Diff 'diff-selection'
    Add-WindowCase Diff 'diff-selection' @{ReadOnly=$true} 'diff-selection-readonly'
    Add-WindowCase Diff 'diff-regex'
    Add-WindowCase Diff 'diff-regex' @{ReadOnly=$true} 'diff-regex-readonly'
    Add-WindowCase Diff 'diff-find-selection'
    Add-WindowCase Diff 'diff-find-selection' @{ReadOnly=$true} 'diff-find-selection-readonly'
    Add-WindowCase Diff 'diff-adjacent' @{Case='Ordinary'}
    Add-WindowCase Diff 'diff-adjacent' @{Case='ReadOnly'} 'diff-adjacent-readonly'
    Add-WindowCase Diff 'file-revisions'
    Add-WindowCase Diff 'file-revisions' @{ReadOnly=$true} 'file-revisions-readonly'
    Add-WindowCase Diff 'file-picture'
    Add-WindowCase Diff 'file-picture' @{ReadOnly=$true} 'file-picture-readonly'
    Add-WindowCase Diff 'diff-jump'
    Add-WindowCase Diff 'diff-jump' @{ReadOnly=$true} 'diff-jump-readonly'
    Add-WindowCase Diff 'page-selection'
    Add-WindowCase Diff 'image-blend'
    Add-WindowCase Diff 'conflict-partial'
    Add-WindowCase Diff 'empty-preview'
    Add-WindowCase Operations 'commit-copy'
    Add-WindowCase Desktop 'multiline'
    Add-WindowCase Desktop 'changed-files'
    Add-WindowCase Workspace 'related-scope'
    Add-WindowCase Workspace 'worktree-move-draft'
    Add-WindowCase Workspace 'linked-open'
    Add-WindowCase Workspace 'branch-results'
    Add-WindowCase History 'compare-selection'
    Add-WindowCase History 'merge-base' @{Case='Candidates';Navigation=$true;Narrow=$true} 'compare-candidates-narrow'
    Add-WindowCase History 'merge-base' @{Case='Candidates';QuickCache=$true} 'compare-candidates-cache'
    Add-WindowCase History 'history-correctness'
    Add-WindowCase History 'history' @{WideGraph=$true} 'history-wide'
    Add-WindowCase Operations 'partial-approval'
    Add-WindowCase Diff 'reader-refresh'
    Add-WindowCase Diff 'diff' @{Case='Bytes';RapidNavigation=$true;TimeoutSeconds=90} 'diff-Bytes-burst'
    Add-WindowCase Diff 'diff' @{Case='Bytes';RapidNavigation=$true;ReadOnly=$true;TimeoutSeconds=90} 'diff-Bytes-burst-readonly'
    Add-WindowCase Diff 'filtered-selection'
    Add-WindowCase Diff 'page-query'
    Add-WindowCase Diff 'conflict-markers'
    Add-WindowCase Desktop 'activity-scope'
    Add-WindowCase Workspace 'workspace-checks'
    Add-WindowCase Workspace 'manual-summary'
    Add-WindowCase Workspace 'checkout-identity'
    Add-WindowCase Workspace 'checkout-restart'
    if ($PreviousExe) {Add-WindowCase Workspace 'legacy-checkout' @{PreviousExe=$PreviousExe}}
    Add-WindowCase Desktop 'companion'
    Add-WindowCase Desktop 'file-launch'
    Add-WindowCase Desktop 'file-finder'
    Add-WindowCase Desktop 'programs'
    Add-WindowCase Desktop 'legibility'
    Add-WindowCase History 'history-layout'
    Add-WindowCase History 'history-style'
    Add-WindowCase History 'merge-base'
    Add-WindowCase History 'commit-signature'
    Add-WindowCase History 'merge-base' @{Narrow=$true} 'merge-base-narrow'
    Add-WindowCase Desktop 'custom-actions'
    Add-WindowCase Remote 'clone-options'
    Add-WindowCase Remote 'lfs-object'
    Add-WindowCase Remote 'context-sync'
    Add-WindowCase Remote 'submodule-edit'
    Add-WindowCase Operations 'index-flags'
    Add-WindowCase Operations 'index-times'
    Add-WindowCase Operations 'index-times' @{Existing=$true} 'index-times-existing'
    Add-WindowCase Operations 'object-cache'
    Add-WindowCase Operations 'untracked-restore'
    Add-WindowCase Operations 'gitflow'
    Add-WindowCase Operations 'group-replay'
    Add-WindowCase Operations 'checkout-advance'
    Add-WindowCase Operations 'checkout-direct'
    Add-WindowCase Operations 'commit-composer'
    Add-WindowCase Operations 'draft-guard'
    Add-WindowCase Operations 'composer-guard'
    Add-WindowCase Operations 'stage-file'
    Add-WindowCase Operations 'local-model'
    Add-WindowCase History 'merge-base' @{Navigation=$true;Case='Unique'} 'merge-base-navigate'
    Add-WindowCase History 'merge-base' @{Navigation=$true;Case='Ancestor'} 'merge-base-ancestor'
    Add-WindowCase History 'merge-base' @{Cache=$true;Case='Unique'} 'merge-base-cache'
    Add-WindowCase History 'merge-base' @{QuickCache=$true;Case='Multiple'} 'merge-base-quick-cache'
    Add-WindowCase Operations 'working-panes'
    Add-WindowCase Operations 'reference-review'
    foreach ($name in 'workspace-profile','workspace-tree','relink','worktree-parity') { Add-WindowCase Workspace $name }
}
Add-WindowCase History 'history' @{Graph=$true}
foreach ($name in 'commit-menu','commit-info','revision','bisect') {Add-WindowCase History $name}
foreach ($name in 'Reader','Detail','LongLine','MixedText','Image','ImageLfs','Rows','Bytes','HugeLine','Binary','Files','Patch','Inspect','Blocks') {
    Add-WindowCase Diff 'diff' @{Case=$name} "diff-$name"
}
if (!$Legacy) {
    foreach ($name in 'DiffSelection','DiffScroll','Utf16','FullText','FirmwareSyntax','ImageCross','ConflictResult','ConflictDraft','ExternalMerge','MailPatch','MailImport') {
        Add-WindowCase Diff 'diff' @{Case=$name;TimeoutSeconds=90} "diff-$name"
        Add-WindowCase Diff 'diff' @{Case=$name;ReadOnly=$true;TimeoutSeconds=90} "diff-$name-readonly"
    }
}
foreach ($name in 'diff-actions','repository-settings','checkout','stash','recovery','sequence','reset','interactive') {Add-WindowCase Operations $name}
foreach ($name in 'connect','sync','modules') {Add-WindowCase Remote $name}
if ($GitWithLfs) {Add-WindowCase Remote 'modules' @{GitWithLfs=$GitWithLfs} 'modules-lfs'}
