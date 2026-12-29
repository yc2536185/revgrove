#Requires -Version 7.2
[CmdletBinding()]
param(
    [ValidateSet('Reader','Detail','LongLine','MixedText','DiffSelection','DiffScroll','Image','ImageCross','ImageLfs','Rows','Bytes','HugeLine','Binary','Files','Patch','Inspect','Blocks','ConflictResult','ConflictDraft','ExternalMerge','MailPatch','MailImport','Utf16','FullText','FirmwareSyntax')]
    [string] $Case = 'Reader',
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [switch] $CaptureImages,
    [switch] $RapidNavigation,
    [switch] $ReadOnly,
    [ValidateRange(10,300)] [int] $TimeoutSeconds = 45
)
# Only send window-local messages to the process launched by WindowProbe on
# its private desktop. No foreground focus, physical input or clipboard use.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Use Windows PowerShell 7.2 or later.' }
if ($RapidNavigation -and $Case -ne 'Bytes') {throw 'Use -RapidNavigation with the Bytes case.'}
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
foreach ($name in 'OwnsWindow','RequestClose','Pointer','Click','Text','Key','Resize','ClientSizeDips') {
    if (![RevGroveProbe].GetMethod($name)) { throw 'The live-layout WindowProbe is required.' }
}
$root = Split-Path $PSScriptRoot
$toolRoot = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $toolRoot 'git\cmd\git.exe'
if (!(Test-Path -LiteralPath $git)) { throw "Private Git missing ($git)." }
$run = Join-Path $root ('.local\diff-smoke\' + [guid]::NewGuid().ToString('N'))
$repo = Join-Path $run 'sample'
$data = Join-Path $run 'data'
$template = Join-Path $run 'empty-template'
$homeDir = Join-Path $run 'home'
$temporaryDir = Join-Path $run 'tmp'
$null = New-Item -ItemType Directory -Path $repo,$data,$template,$homeDir,$temporaryDir
$layout = Join-Path $run 'layout.json'
$timing = Join-Path $run 'timings.tsv'
$scroll = Join-Path $run 'visible.tsv'
$config = Join-Path $run 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
Write-Host "Artifacts $run"
$probe = [RevGroveProbe]::new()
$expectDirectExit=$false
$report = [ordered]@{
    Case = $Case
    ReadOnly = [bool]$ReadOnly
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Controls = [Collections.Generic.List[string]]::new()
    Checks = [ordered]@{}
    ExitCode = $null
    Passed = $false
}

function New-DiffProcess([string] $Program) {
    $start = [Diagnostics.ProcessStartInfo]::new($Program)
    $start.WorkingDirectory = $repo
    $start.CreateNoWindow = $true
    $start.UseShellExecute = $false
    $vars = $start.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['TEMP'] = $temporaryDir
    $vars['TMP'] = $temporaryDir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_CEILING_DIRECTORIES'] = $run
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    $vars['PATH'] = (Split-Path $git) + ';' + $vars['PATH']
    return $start
}

function Invoke-SampleGit([string[]] $Arguments, [int] $Expected = 0) {
    $info = New-DiffProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in @('-c','user.name=Diff fixture','-c','user.email=diff@example.invalid','-c','core.autocrlf=false') + $Arguments) {
        $info.ArgumentList.Add($arg)
    }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode -ne $Expected) {
            # Keep the failing stage without recording Git arguments or file contents.
            $verb=if ($Arguments.Count -and $Arguments[0] -cmatch '^[a-z][a-z-]{0,31}$') {$Arguments[0]} else {'other'}
            $report.GitFailure=[ordered]@{Command=$verb;Expected=$Expected;Actual=$child.ExitCode;Controls=$report.Controls.Count}
            throw "Fixture Git $verb failed ($($child.ExitCode), expected $Expected)."
        }
        $output.GetAwaiter().GetResult().TrimEnd()
    } finally { $child.Dispose() }
}

function Save-DiffFixture([string] $Title) {
    $null = Invoke-SampleGit @('add','--','.')
    $null = Invoke-SampleGit @('commit','-q','--no-gpg-sign','-m',$Title)
}

function New-ImagePointers([int] $Width,[int] $Height,[bool] $Changed) {
    # Synthetic RGBA PNGs. Only the committed LFS pointers live in the checkout.
    Add-Type -AssemblyName System.Drawing
    $bitmap = [Drawing.Bitmap]::new($Width,$Height)
    $memory = [IO.MemoryStream]::new()
    try {
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $graphics.Clear([Drawing.Color]::FromArgb(36,145,212))
            if ($Changed) { $graphics.FillRectangle([Drawing.Brushes]::Orange,80,20,160,120) }
        } finally { $graphics.Dispose() }
        if ($Changed) { $bitmap.SetPixel(5,5,[Drawing.Color]::FromArgb(128,36,145,212)) }
        $bitmap.Save($memory,[Drawing.Imaging.ImageFormat]::Png)
        $bytes = $memory.ToArray()
    } finally {
        $bitmap.Dispose()
        $memory.Dispose()
    }
    foreach ($name in 'a-对照.png','b-校验失败.png','c-缺失.png') {
        if ($name[0] -ne 'a') { $bytes = [byte[]]($bytes + [byte][char]$name[0]) }
        $oid = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
        $pointer = "version https://git-lfs.github.com/spec/v1`noid sha256:$oid`nsize $($bytes.Length)`n"
        $path = Join-Path $repo $name
        [IO.File]::WriteAllText($path,$pointer)
        # Keep Git's separate status scan out of its same-second index race.
        # The probe marker below must measure preview reads, not fixture setup.
        [IO.File]::SetLastWriteTimeUtc($path,[DateTime]::UtcNow.AddMinutes(-1))
        if ($name[0] -eq 'c') { continue }
        $dir = Join-Path $repo ".git/lfs/objects/$($oid.Substring(0,2))/$($oid.Substring(2,2))"
        $null = [IO.Directory]::CreateDirectory($dir)
        if ($name[0] -eq 'b') { $bytes[-1] = 0 } # Same size and decodable, wrong hash.
        [IO.File]::WriteAllBytes((Join-Path $dir $oid),$bytes)
    }
}

function New-DiffFixture {
    $null = Invoke-SampleGit @('init','-q','-b','main','.')
    $actual = Invoke-SampleGit @('rev-parse','--show-toplevel')
    if ([IO.Path]::GetFullPath($actual) -ne $repo -or (Invoke-SampleGit @('remote'))) {
        throw 'Expected an independent local fixture without remotes.'
    }
    if ($Case -eq 'ImageCross') {
        Add-Type -AssemblyName System.Drawing
        foreach ($shape in @(@(4096,64),@(64,4096))) {
            $bitmap=[Drawing.Bitmap]::new($shape[0],$shape[1])
            $memory=[IO.MemoryStream]::new()
            try {
                $g=[Drawing.Graphics]::FromImage($bitmap)
                try { $g.Clear([Drawing.Color]::FromArgb(36,145,212)) } finally { $g.Dispose() }
                if ($shape[0] -eq 64) { $bitmap.SetPixel(33,33,[Drawing.Color]::FromArgb(128,36,145,212)) }
                $bitmap.Save($memory,[Drawing.Imaging.ImageFormat]::Png)
                [IO.File]::WriteAllBytes((Join-Path $repo '交叉.png'),$memory.ToArray())
            } finally {
                $bitmap.Dispose()
                $memory.Dispose()
            }
            Save-DiffFixture "Synthetic $($shape[0])x$($shape[1])"
        }
        return
    }
    if ($Case -eq 'FirmwareSyntax') {
        # Inert strings only. No controller, compiler, shell or project is opened.
        $samples=[ordered]@{
            'a-计数.st'=@('PROGRAM PulseTest','VAR_INPUT','    Channel AT %IW0 : WORD;','END_VAR',
                '(* 检查采样周期 *)','gate(PT := T#20ms);','mask := WORD#16#FF00;','END_PROGRAM')
            'b-采样.c'=@('#include <stdint.h>','typedef uint16_t sample_t;',
                'static inline sample_t read_channel(__IO uint32_t *value) {','    return *value & 0xFFFu; // 原始值','}')
            'c-设备.h'=@('#pragma once','namespace sample {','__STATIC_INLINE uint32_t ticks(void);','}')
            'd-脉冲.v'=@('module counter(input wire clk);','(* keep =','  "true" *) reg [7:0] count;',
                'always @(posedge clk) count <= 8''h2a;','endmodule')
            'e-配置.xml'=@('<?xml version="1.0" encoding="UTF-8"?>','<!-- 模块配置 -->',
                '<xm:Module xmlns:xm="urn:fixture">','  <Channel key="A">输入 &amp; 输出</Channel>',
                '  <![CDATA[<raw>not a tag</raw>]]>','</xm:Module>')
            'f-演示.ps1'=@('<# test fixture','only a synthetic sample #>','param([string] $Path)',
                'Get-Content -LiteralPath $Path | Where-Object { $_ -match "test" }')
        }
        foreach($entry in $samples.GetEnumerator()){
            [IO.File]::WriteAllLines((Join-Path $repo $entry.Key),[string[]]$entry.Value)
        }
        Save-DiffFixture 'Inert source examples'
        return
    }
    if ($Case -eq 'Utf16') {
        $le=[Text.UnicodeEncoding]::new($false,$true,$true)
        $be=[Text.UnicodeEncoding]::new($true,$true,$true)
        $plain=[Text.UnicodeEncoding]::new($false,$false,$true)
        $files=@('a-温度.st','b-双端.v','c-无签名.h','d-代理.xml') | ForEach-Object { Join-Path $repo $_ }
        [IO.File]::WriteAllText($files[0],('A'*16382)+'旧值'+[Environment]::NewLine+'旧侧',$le)
        [IO.File]::WriteAllText($files[1],'旧版 混合 good',$be)
        [IO.File]::WriteAllText($files[2],'#define OLD 1',$plain)
        [IO.File]::WriteAllText($files[3],('B'*16382)+'旧版',$le)
        Save-DiffFixture 'UTF-16 before'
        [IO.File]::WriteAllText($files[0],('A'*16382)+'跨页'+[Environment]::NewLine+'第二处 跨页',$le)
        [IO.File]::WriteAllText($files[1],'新版号 混合 good',$le)
        [IO.File]::WriteAllText($files[2],'#define NEW 2',$plain)
        [IO.File]::WriteAllText($files[3],('B'*16382)+'🧪<端口/>',$le)
        Save-DiffFixture 'UTF-16 after'
        [IO.File]::AppendAllText($files[0],[Environment]::NewLine+'新调整',$le)
        $report.FileHash=(Get-FileHash -LiteralPath $files[0]).Hash
        return
    }
    if ($Case -eq 'FullText') {
        $file=Join-Path $repo 'a-main.st'
        $large=Join-Path $repo 'b-超限.c'
        $close=Join-Path $repo 'c-context.st'
        $space=Join-Path $repo 'd-space.st'
        $lines=[string[]]@(1..220 | ForEach-Object { "value := value + $_; // 合成样本" })
        $near=[string[]]@(1..36 | ForEach-Object { "input := $_;" })
        $lines[119]='(* FULL_CONTEXT_HIDDEN *)'
        $middle=('x'+[char]10)*250005
        [IO.File]::WriteAllLines($file,$lines)
        [IO.File]::WriteAllText($large,$middle+'before'+[char]10+$middle)
        [IO.File]::WriteAllLines($close,$near)
        [IO.File]::WriteAllText($space,"first`nvalue := 5;`n")
        Save-DiffFixture 'Before full context'
        $lines[18]='value := value + 125;'
        $lines[191]='value := value + 246;'
        [IO.File]::WriteAllLines($file,$lines)
        [IO.File]::WriteAllText($large,$middle+'after'+[char]10+$middle)
        $near[9]='input := 1000;'
        $near[18]='input := 1900;'
        [IO.File]::WriteAllLines($close,$near)
        [IO.File]::WriteAllText($space,"first`r`nvalue   := 5;`r`n")
        Save-DiffFixture 'Two distant changes'
        $lines[18]='value := value + 1000;'
        [IO.File]::WriteAllLines($file,$lines)
        $report.FileHash=(Get-FileHash -LiteralPath $file).Hash
        $report.IndexBefore=Invoke-SampleGit @('ls-files','--stage','-z')
        foreach ($n in 3,4) {
            $patch=Invoke-SampleGit @('diff','--no-ext-diff','--no-textconv',"-U$n",'HEAD^','HEAD','--','c-context.st')
            $count=[regex]::Matches($patch,'(?m)^@@ ').Count
            $expected=if ($n -eq 3) { 2 } else { 1 }
            if ($count -ne $expected) { throw "Expected split -U3 and merged -U4 patches, got $count at -U$n" }
        }
        $raw=Invoke-SampleGit @('diff','-U4','--ignore-cr-at-eol','HEAD^','HEAD','--','d-space.st')
        $hidden=Invoke-SampleGit @('diff','-U4','--ignore-cr-at-eol','--ignore-space-change','--ignore-blank-lines','HEAD^','HEAD','--','d-space.st')
        if (!$raw -or $hidden) {throw 'Whitespace fixture must disappear only after ignoring space changes.'}
        $report.Checks['Git distinguishes the 3/4 context boundary and CR/space filters']=$true
        return
    }
    if ($Case -eq 'MailImport') {
        $null=Invoke-SampleGit @('config','user.name','本地开发者')
        $null=Invoke-SampleGit @('config','user.email','receiver@example.invalid')
        $sender=Join-Path $run 'sender'
        $null=Invoke-SampleGit @('init','-q','-b','main',$sender)
        foreach ($rootDir in $repo,$sender) {
            [IO.File]::WriteAllText((Join-Path $rootDir '说明 [1].txt'),'base'+[char]10)
            $null=Invoke-SampleGit @('-C',$rootDir,'add','-A')
            $null=Invoke-SampleGit @('-C',$rootDir,'commit','-qm','initial')
        }
        $base=Invoke-SampleGit @('-C',$sender,'rev-parse','HEAD')
        [IO.File]::WriteAllText((Join-Path $sender '说明 [1].txt'),'正文第一行'+[char]10)
        $null=Invoke-SampleGit @('-C',$sender,'add','-A')
        $null=Invoke-SampleGit @('-C',$sender,'commit','-qm','第一封邮件','-m','保留中文正文','--author=真实样本 <sender@example.invalid>')
        [IO.File]::WriteAllText((Join-Path $sender '其它 文件.md'),'第二个文件'+[char]10)
        $null=Invoke-SampleGit @('-C',$sender,'add','-A')
        $null=Invoke-SampleGit @('-C',$sender,'commit','-qm','第二封邮件','--author=另一作者 <another@example.invalid>')
        $mail=Invoke-SampleGit @('-C',$sender,'-c','core.quotepath=false','format-patch','--stdout','--no-signature','--full-index','--no-renames',"$base..HEAD")
        [IO.File]::WriteAllText((Join-Path $run '中文邮件 [2].mbox'),$mail+[char]10)
        $report.ExpectedTree=Invoke-SampleGit @('-C',$sender,'rev-parse','HEAD^{tree}')
        $report.SourceRefs=Invoke-SampleGit @('show-ref')
        $report.IndexBefore=(Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash
        return
    }
    if ($Case -eq 'MailPatch') {
        $file=Join-Path $repo '通道 [1].txt'
        [IO.File]::WriteAllText($file,'初始值'+[char]10)
        Save-DiffFixture '初始文本'
        [IO.File]::WriteAllBytes((Join-Path $repo '文件.bin'),[byte[]]@(0,1,2,128,255,0,42))
        Save-DiffFixture '加入二进制'
        [IO.File]::AppendAllText($file,'第二行'+[char]10)
        Save-DiffFixture '修改中文行'
        [IO.File]::AppendAllText($file,'尚未提交的修改'+[char]10)
        $report.IndexBefore=Invoke-SampleGit @('ls-files','--stage','-z')
        $report.FileBefore=(Get-FileHash -LiteralPath $file).Hash
        return
    }
    if ($Case -eq 'DiffScroll') {
        $script:ScrollRows=@{}
        $file=Join-Path $repo 'a-拖选.rs'
        foreach ($side in 'old','new') {
            $lines=[string[]]@(0..179 | ForEach-Object {
                "中文"+[char]9+"Xyz $_ $side"
            })
            for ($i=12; $i -lt $lines.Length; $i+=6) {
                if (($side -eq 'old') -eq ($i%12 -eq 0)) {
                    $lines[$i]+=(' 输入A👩‍💻 ' * 18)
                }
            }
            $script:ScrollRows[$side]=$lines
            [IO.File]::WriteAllLines($file,$lines)
            Save-DiffFixture $side
        }
        return
    }
    if ($Case -eq 'DiffSelection') {
        $file=Join-Path $repo 'a-选择.rs'
        $other=Join-Path $repo 'b.txt'
        $lines=[string[]]@(0..51 | ForEach-Object {"// 固定上下文 $_"})
        $lines[3]='let old_one = sample(123); // 旧侧首行'
        $lines[4]='let old_two = sample(456); // 第二行'
        $lines[10]='let old_three = 789;'
        $lines[44]='let old_last = 900;'
        [IO.File]::WriteAllLines($file,$lines)
        [IO.File]::WriteAllText($other,'before')
        Save-DiffFixture 'First'
        $lines[3]='let new_one = sample(321); // 新侧首行'
        $lines[4]='let new_two = sample(654); // 第二行'
        $lines[10]='let new_three = 999; // '+('长行 A👩‍💻 ' * 46)
        $lines[44]='let new_last = 909;'
        [IO.File]::WriteAllLines($file,$lines)
        [IO.File]::WriteAllText($other,'after')
        Save-DiffFixture 'Changes within and across hunks'
        $lines[3]='let disk_one = sample(111);'
        $lines[4]='let disk_two = sample(222);'
        [IO.File]::WriteAllLines($file,$lines)
        $report.IndexBefore=Invoke-SampleGit @('rev-parse',':a-选择.rs')
        $report.WorkBefore=(Get-FileHash -LiteralPath $file).Hash
        return
    }
    if ($Case -in 'ConflictResult','ExternalMerge') {
        $file=Join-Path $repo 'conflict.txt'
        $utf8Bom=[Text.UTF8Encoding]::new($true)
        [IO.File]::WriteAllText((Join-Path $repo '.gitattributes'),'conflict.txt -text conflict-marker-size=9'+[char]10)
        [IO.File]::WriteAllText($file,(@('头部','祖先','尾行') -join [Environment]::NewLine),$utf8Bom)
        Save-DiffFixture 'Base'
        $null=Invoke-SampleGit @('switch','-q','-c','incoming')
        [IO.File]::WriteAllText($file,(@('头部','对方','尾行') -join [Environment]::NewLine),$utf8Bom)
        Save-DiffFixture 'Incoming'
        $null=Invoke-SampleGit @('switch','-q','main')
        [IO.File]::WriteAllText($file,(@('头部','本地','尾行') -join [Environment]::NewLine),$utf8Bom)
        Save-DiffFixture 'Local'
        $null=Invoke-SampleGit @('-c','merge.conflictStyle=diff3','merge','--no-edit','incoming') 1
        if (([regex]::Matches([IO.File]::ReadAllText($file),'(?m)^<<<<<<<<< ')).Count -ne 1) {
            throw 'Expected a single native diff3 conflict.'
        }
        return
    }
    if ($Case -eq 'ConflictDraft') {
        $file=Join-Path $repo 'conflict.txt'
        [IO.File]::WriteAllText((Join-Path $repo '.gitattributes'),'*.txt -text conflict-marker-size=9'+[char]10)
        [IO.File]::WriteAllText($file,(Get-ConflictContent @(('祖'*62),('祖先'+[char]9+'第二行')) @('base2') @('base3')))
        Save-DiffFixture 'Base'
        $null=Invoke-SampleGit @('switch','-q','-c','incoming')
        [IO.File]::WriteAllText($file,(Get-ConflictContent @('对方',('入站'+[char]9+'第二行')) @('in2') @('in3')))
        Save-DiffFixture 'Incoming'
        $null=Invoke-SampleGit @('switch','-q','main')
        [IO.File]::WriteAllText($file,(Get-ConflictContent @(('本'*30),('本地'+[char]9+'第二行')) @('mine2') @('mine3')))
        Save-DiffFixture 'Current'
        $null=Invoke-SampleGit @('-c','merge.conflictStyle=diff3','merge','--no-edit','incoming') 1
        return
    }
    if ($Case -eq 'Blocks') {
        $file = Join-Path $repo 'conflict.txt'
        [IO.File]::WriteAllText((Join-Path $repo '.gitattributes'),'*.txt conflict-marker-size=9'+[char]10)
        [IO.File]::WriteAllText($file,(Get-ConflictContent @('base1') @('base2') @('base3')))
        Save-DiffFixture 'Base'
        $null = Invoke-SampleGit @('switch','-q','-c','incoming')
        [IO.File]::WriteAllText($file,(Get-ConflictContent @('in1') @('in2') @('in3')))
        Save-DiffFixture 'Incoming'
        $null = Invoke-SampleGit @('switch','-q','main')
        [IO.File]::WriteAllText($file,(Get-ConflictContent @('mine1') @('mine2') @('mine3')))
        Save-DiffFixture 'Current'
        $null = Invoke-SampleGit @('-c','merge.conflictStyle=diff3','merge','--no-edit','incoming') 1
        if (([regex]::Matches([IO.File]::ReadAllText($file),'(?m)^<<<<<<<<< ')).Count -ne 3) {
            throw 'Expected three native conflict regions.'
        }
        return
    }
    if ($Case -eq 'Files') {
        $files = @('boards/rtl/top.v','boards/rtl/wrap.v','boards/st/main.st','docs/规格.md','root.txt')
        foreach ($relative in $files) {
            $path = Join-Path $repo $relative
            $null = [IO.Directory]::CreateDirectory((Split-Path $path))
            [IO.File]::WriteAllText($path,"sample $relative")
        }
        Save-DiffFixture 'Mixed folder tree'
        foreach ($name in $files[0..1]) { [IO.File]::AppendAllText((Join-Path $repo $name),' edit') }
        return
    }
    if ($Case -eq 'Inspect') {
        [IO.File]::WriteAllText((Join-Path $repo 'a-unrelated.txt'),'not the source file')
        [IO.File]::WriteAllLines((Join-Path $repo 'z-initial.rs'),[string[]]@('fn kept() {}','fn previous() {}','fn unchanged() {}'))
        Save-DiffFixture 'first'
        $null = Invoke-SampleGit @('mv','--','z-initial.rs','z-middle.rs')
        Save-DiffFixture 'first rename'
        [IO.File]::WriteAllLines((Join-Path $repo 'z-middle.rs'),[string[]]@('fn kept() {}','fn edited() {}','fn unchanged() {}'))
        Save-DiffFixture 'edit'
        $null = Invoke-SampleGit @('mv','--','z-middle.rs','z-final.rs')
        Save-DiffFixture 'last rename'
        $file = Join-Path $repo 'z-final.rs'
        [IO.File]::WriteAllLines($file,[string[]]@('fn kept() {}','fn staged() {}','fn unchanged() {}'))
        $null = Invoke-SampleGit @('add','--','z-final.rs')
        [IO.File]::WriteAllLines($file,[string[]]@('fn disk_only() {}','fn staged() {}','fn unchanged() {}'))
        return
    }
    if ($Case -eq 'Patch') {
        $file = Join-Path $repo 'preview.txt'
        [IO.File]::WriteAllText($file,'old'+[char]10)
        Save-DiffFixture 'Old text'
        [IO.File]::WriteAllText($file,'new'+[char]10)
    } elseif ($Case -eq 'Binary') {
        # A complete binary can be staged as a file. The overlapping triple
        # spans a page boundary and must still be counted at both starts.
        $file = Join-Path $repo 'firmware.bin'
        $bin = [byte[]]::new(65537)
        [IO.File]::WriteAllBytes($file,$bin)
        Save-DiffFixture 'Old binary'
        foreach ($position in 32766..32769) { $bin[$position] = 0x55 }
        [IO.File]::WriteAllBytes($file,$bin)
    } elseif ($Case -eq 'ImageLfs') {
        New-ImagePointers 320 200 $false
        Save-DiffFixture 'Old pointer'
        New-ImagePointers 400 160 $true
        Save-DiffFixture 'New pointer'
        $sibling=Join-Path $run 'linked'
        $null=Invoke-SampleGit @('worktree','add','-q','--detach',$sibling,'HEAD')
        foreach ($image in Get-ChildItem -LiteralPath $sibling -Filter '*.png') {
            [IO.File]::SetLastWriteTimeUtc($image.FullName,[DateTime]::UtcNow.AddMinutes(-1))
        }
        $null=Invoke-SampleGit @('-C',$sibling,'update-index','--refresh')
        $null = Invoke-SampleGit @('config','--local','filter.probe.clean','echo clean > filter-ran')
        $null = Invoke-SampleGit @('config','--local','filter.probe.smudge','echo smudge > filter-ran')
        $null = [IO.Directory]::CreateDirectory((Join-Path $repo '.git/info'))
        [IO.File]::WriteAllText((Join-Path $repo '.git/info/attributes'),"*.png filter=probe`n")
        return
    } elseif ($Case -eq 'Image') {
        # Two synthetic 2x2 RGB bitmaps. No remote assets or downloads.
        $file = Join-Path $repo '颜色.bmp'
        $bmp = [byte[]]::new(70)
        $bmp[0] = 66
        $bmp[1] = 77
        $bmp[2] = 70
        $bmp[10] = 54
        $bmp[14] = 40
        $bmp[18] = 2
        $bmp[22] = 2
        $bmp[26] = 1
        $bmp[28] = 24
        $bmp[34] = 16
        $bmp[54] = 255
        $bmp[58] = 255
        $bmp[64] = 255
        [IO.File]::WriteAllBytes($file,$bmp)
        Save-DiffFixture 'Before'
        $bmp[54] = 120
        $bmp[62] = 255
        [IO.File]::WriteAllBytes($file,$bmp)
    } elseif ($Case -eq 'Detail') {
        $file = Join-Path $repo 'detail.rs'
        $source = @(1..240 | ForEach-Object { "fn f$_() { let value = $_ + 1; }" })
        $source[15] = '/* hidden_context 中文 */'+[char]13
        [IO.File]::WriteAllText($file,[string]::Join([char]10,$source))
        Save-DiffFixture 'Initial reader fixture'
        foreach ($k in 12,18,52,58,92,98,132,138,172,178,212,218) {
            $source[$k] = [string][char]9 + "let result$k = old.value($k);  " + [char]13
        }
        [IO.File]::WriteAllText($file,[string]::Join([char]10,$source))
    } elseif ($Case -eq 'MixedText') {
        $file=Join-Path $repo '混合文本.rs'
        $lines=[string[]]@('fn sample() {','    // 读取','    // 保持',
            '    let old_value = ADC + adc + ADC_24;', '    // 旧版通道',
            '    // setup','    // 间隔','    // ADC 附注','    // 保持','    // 调整',
            '    // 短行','    // 数据','}')
        [IO.File]::WriteAllLines($file,$lines)
        Save-DiffFixture 'Before mixed text'
        $lines[3]='    let new_value = ADC + adc + ADC_24 + _ADC + ADC1 + 子ADC + ADC尾 + [ADC];'
        $lines[4]='    // 新版通道'
        $lines[10]='    // '+("测量`tA👩‍💻e`u{301} 计数 " * 2000)+' 终点 '
        [IO.File]::WriteAllLines($file,$lines)
    } elseif ($Case -eq 'LongLine') {
        $file = Join-Path $repo 'long.rs'
        $source = @(1..45 | ForEach-Object { "fn value$_() {}" })
        [IO.File]::WriteAllLines($file,$source)
        Save-DiffFixture 'Short'
        $source[1] = 'let x = "' + ('abc' * 10000) + '中文_END_MARKER";'
        $source[36] = 'fn another() { /* SECOND */ }'
        [IO.File]::WriteAllLines($file,$source)
    } else {
        $file = Join-Path $repo 'large.txt'
        [IO.File]::WriteAllText($file,'base')
        Save-DiffFixture 'Small'
        if ($Case -eq 'Rows') {
            [IO.File]::WriteAllText($file,('x'+[char]10)*500001)
        } else {
            $chunk = [Text.Encoding]::ASCII.GetBytes(('x' * 1048576))
            $stream = [IO.File]::Create($file)
            try {
                $size = if ($Case -eq 'HugeLine') { 2 } else { 65 }
                foreach ($unused in 1..$size) { $stream.Write($chunk) }
                $stream.Position=65534
                $stream.Write([Text.Encoding]::UTF8.GetBytes('跨页中文'))
                $stream.Position=$stream.Length-11
                $stream.Write([Text.Encoding]::ASCII.GetBytes('TAIL_MARKER'))
            }
            finally { $stream.Dispose() }
        }
    }
    Save-DiffFixture 'After'
    $report.FileBytes = (Get-Item -LiteralPath $file).Length
    if ($Case -eq 'Detail') {
        foreach ($k in 12,18,52,58,92,98,132,138,172,178,212,218) {
            $source[$k] = [string][char]9 + "let result$k = new.route($k);  "
        }
        [IO.File]::WriteAllText($file,[string]::Join([char]10,$source))
    } elseif ($Case -eq 'Rows') {
        [IO.File]::WriteAllText($file,('y'+[char]10)*500001)
    } elseif ($Case -eq 'Binary') {
        $bin[5] = 0xAA
        [IO.File]::WriteAllBytes($file,$bin)
    }
}

function Get-ConflictContent([string[]] $First,[string[]] $Second,[string[]] $Third) {
    (@('top') + $First + @('A1','A2','A3','A4','A5','A6') + $Second +
        @('B1','B2','B3','B4','B5','B6') + $Third + @('bottom','')) -join [char]10
}

# The sequence panel, conflict inspector and write proposal can all be
# painted in one frame. Only act on an exposed control in the expected view.
function Invoke-ConflictStep(
    [string]$Control, [string[]]$After=@(), [string[]]$With=@(), [string[]]$Without=@(),
    [switch]$ObserveOnly, [switch]$Focused
) {
    if ($Control -notin 'plan-confirm','plan-cancel','plan-retry') {
        $Without += 'plan-confirm','plan-cancel','plan-retry','plan-preview'
    }
    if ($Control -in 'conflict-keep','conflict-discard') {
        $With += 'conflict-keep','conflict-discard'
        $Without += 'conflict-explorer'
    } else {
        $Without += 'conflict-keep','conflict-discard'
    }
    if ($Control -in 'conflict-inspect','undo-resolution-0') {
        # The worktree card stays painted underneath both the inspector
        # and its discard prompt. The acceptance trace can precede repaint.
        $With += 'hub-state'
        $Without += 'conflict-explorer','conflict-both','conflict-close','block-back'
        if ($Control -eq 'conflict-inspect') { $With += 'conflict-locate' }
    }
    Invoke-PaintedDiffStep $Control $After $With $Without -ObserveOnly:$ObserveOnly -Focused:$Focused
}

# Completion can precede the first paint of a dialog or the view beneath it.
# Observe stable controls together and dispatch each requested action only once.
function Invoke-PaintedDiffStep(
    [string]$Control, [string[]]$After=@(), [string[]]$With=@(), [string[]]$Without=@(),
    [switch]$ObserveOnly, [switch]$Focused, [switch]$Secondary
) {
    $sample=@{Previous=''}
    $step=$report.Controls.Count
    Wait-DiffCheck "visible $Control on top at step $step" {
        $v=Get-DiffLayout
        $box=$v[$Control]
        $client=$probe.ClientSizeDips()
        if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4 -or
            $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {
            $sample.Previous=''
            return $false
        }
        foreach ($key in $Without) {
            if ($v.Contains($key)) { $sample.Previous=''; return $false }
        }
        $geometry=@(foreach ($key in @($Control)+$With) {
            if (!$v.Contains($key)) { $sample.Previous=''; return $false }
            $v[$key] -join ','
        })
        if ($Focused) {
            $ready=$v['text-input-ready']
            if (!$ready -or $ready.Count -ne 4 -or $ready[2] -lt 3 -or $ready[3] -lt 3 -or
                [math]::Abs($ready[0]-$box[0])+2 -gt $box[2]/2 -or
                [math]::Abs($ready[1]-$box[1])+2 -gt $box[3]/2) {
                $sample.Previous=''
                return $false
            }
            $geometry+=($ready -join ',')
        }
        $signature=$geometry -join '/'
        if ($sample.Previous -cne $signature) {
            $sample.Previous=$signature
            return $false
        }
        $sample.Box=$box
        $sample.Before=Read-ProbeFile $timing
        return $sample.Before.Length -gt 0
    }
    if ($ObserveOnly) {return}
    $probe.Click($sample.Box[0],$sample.Box[1],[bool]$Secondary)
    if ($Secondary) { $report.Controls.Add("$Control context") } else { $report.Controls.Add($Control) }
    if ($After.Count) {
        # Match complete events in order, only in the log appended by this
        # action. Never repeat the click to obtain a missing result.
        Wait-DiffCheck "$Control at step $step produced $($After -join ', ')" {
            $log=Read-ProbeFile $timing
            if (!$log.StartsWith($sample.Before,[StringComparison]::Ordinal)) {return $false}
            $fresh=$log.Substring($sample.Before.Length)
            if ($After -ccontains 'plan-ready' -and $After -cnotcontains 'plan-rejected' -and
                $fresh -cmatch '(?m)\tplan-rejected\r?$') {
                throw "Proposal rejected after $Control at step $step. Inspect $run."
            }
            foreach ($expected in $After) {
                $match=[regex]::Match($fresh,'(?m)\t'+[regex]::Escape($expected)+'\r?$')
                if (!$match.Success) {return $false}
                $fresh=$fresh.Substring($match.Index+$match.Length)
            }
            return $true
        }
    }
}

function Send-ConflictText([ValidateSet('Block','Result')][string]$Editor,[string]$Value,[switch]$NewLine) {
    $field,$submit=if ($Editor -eq 'Block') { 'block-field','block-save-edit' } else { 'result-field','result-preview' }
    Invoke-ConflictStep $field -With $submit,'block-back' -Without 'block-review','block-preview' -ObserveOnly -Focused
    if ($NewLine) { $probe.Key(0x0d) }
    $probe.Text($Value)
}

# Permit a concurrent app writer while polling event logs.
function Read-ProbeFile([string] $Path) {
    if (!(Test-Path -LiteralPath $Path)) { return '' }
    try {
        $records = [IO.Path]::GetExtension($Path) -eq '.tsv'
        if ($records -and [RevGroveProbe].GetMethod('ReadRecords')) {
            return [string]::Join([char]10,[RevGroveProbe]::ReadRecords($Path))
        }
        if (!$records -and [RevGroveProbe].GetMethod('ReadShared')) {
            return [RevGroveProbe]::ReadShared($Path)
        }
        # Also allow running the same script with an older probe binary.
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $stream = [IO.File]::Open($Path,[IO.FileMode]::Open,[IO.FileAccess]::Read,$share)
        try {
            $reader = [IO.StreamReader]::new($stream)
            try {
                $text=$reader.ReadToEnd()
                if ($records) { return $text.Substring(0,$text.LastIndexOf([char]10)+1) }
                return $text
            } finally { $reader.Dispose() }
        } finally { $stream.Dispose() }
    } catch [IO.IOException] { return '' }
}

function Wait-DiffCheck([string] $Label,[scriptblock] $Test) {
    $deadline = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline) {
        $probe.Observe()
        $bad = if ($Case -in 'Blocks','ConflictResult','ExternalMerge' -and !$ReadOnly) { '\terror ' } else { '\t(error |write-error)' }
        if ((Read-ProbeFile $timing) -match $bad) { throw "Application error in $timing." }
        if (& $Test) { $report.Checks[$Label] = $true; return }
        [Threading.Thread]::Sleep(75)
    }
    throw "Timeout waiting for $Label. See $run."
}

function Wait-DiffEvent([string] $Pattern,[int] $Count=1) {
    Wait-DiffCheck "$Pattern ($Count)" { [regex]::Matches((Read-ProbeFile $timing),$Pattern).Count -ge $Count }
}

function Get-DiffLayout {
    $json = Read-ProbeFile $layout
    if (!$json) { return @{} }
    return ($json | ConvertFrom-Json -AsHashtable)
}

function Resize-DiffWindow([int]$Width,[int]$Height) {
    $prior=$probe.ClientSizeDips()
    $probe.Resize($Width,$Height)
    # The find input also shrinks when a hit count appears, before WM_SIZE is
    # painted. Check independent right/bottom anchors from one rendered frame.
    $observations=[ordered]@{Previous=$prior; Requested=@($Width,$Height)}
    $report["Resize-$Width-$Height"]=$observations
    Wait-DiffCheck "painted client after resize $Width x $Height" {
        $client=$probe.ClientSizeDips()
        $v=Get-DiffLayout
        $right=$v['preferences']
        $bottom=$v['activity-open']
        $observations.Client=$client
        if (!$right -or !$bottom) {return $false}
        $dx=$client[0]-$right[0]-$right[2]/2
        $dy=$client[1]-$bottom[1]-$bottom[3]/2
        $observations.RightGap=$dx
        $observations.BottomGap=$dy
        ($client[0] -ne $prior[0] -or $client[1] -ne $prior[1]) -and
            $dx -ge -1 -and $dx -le 32 -and $dy -ge -1 -and $dy -le 16
    }
}

function Invoke-DiffButton([string] $Control, [switch] $Double) {
    $click=@{}
    Wait-DiffCheck "visible $Control" {
        $region = (Get-DiffLayout)[$Control]
        if (!$region -or $region.Count -ne 4 -or $region[2] -le 4 -or $region[3] -le 4) {return $false}
        $client=$probe.ClientSizeDips()
        if ($region[0] -lt 0 -or $region[0] -ge $client[0] -or $region[1] -lt 0 -or $region[1] -ge $client[1]) {return $false}
        $click.Region=$region
        return $true
    }
    $region = $click.Region
    if ($Double) {
        $probe.DoubleClick($region[0],$region[1])
        $report.Controls.Add("double=$Control")
    } else {
        $probe.Click($region[0],$region[1],$false)
        $report.Controls.Add($Control)
    }
    [Threading.Thread]::Sleep(130)
}

function Send-DiffFieldText(
    [ValidateSet('ByteJump','ByteSearch','Find','Jump','Inspect','Files')][string]$Kind,
    [string]$Value
) {
    $field,$action = switch ($Kind) {
        'ByteJump'   { 'byte-field','byte-submit' }
        'ByteSearch' { 'byte-field','byte-submit' }
        'Find'       { 'diff-find-input','↓' }
        'Jump'       { 'diff-jump-input','jump-go' }
        # Live filters have a clear button instead of a submit button.
        'Inspect'    { 'inspect-query','inspect-clear' }
        'Files'      { 'change-dir-0','change-clear' }
    }
    $sample=@{Previous=''}
    Wait-DiffCheck "focused $Kind input before edit at control $($report.Controls.Count)" {
        $frame=Get-DiffLayout
        $box=$frame[$field]
        $button=$frame[$action]
        $ready=$frame['text-input-ready']
        if (!$box -or !$button -or !$ready -or $box.Count -ne 4 -or $button.Count -ne 4 -or $ready.Count -ne 4 -or
            $box[2] -lt 4 -or $box[3] -lt 4 -or $button[2] -lt 4 -or $button[3] -lt 4 -or
            $ready[2] -lt 3 -or $ready[3] -lt 3) {
            $sample.Previous=''
            return $false
        }
        if ($field -eq 'byte-field') {
            # Jump and search reuse the field and submit IDs. Only search
            # has both a scope toggle and a previous-result button.
            $search=$Kind -eq 'ByteSearch'
            if ($frame.Contains('byte-cancel') -or !$frame.Contains('byte-close') -or
                $frame.Contains('byte-scope') -ne $search -or $frame.Contains('byte-prev-hit') -ne $search) {
                $sample.Previous=''
                return $false
            }
        } elseif ($Kind -eq 'Files') {
            # This filter lacks its own layout tag. Its field spans from
            # the left of the full-width folder row to the clear button.
            $left=$box[0]-$box[2]/2
            $right=$button[0]-$button[2]/2
            $box=@((($left+$right)/2),$button[1],($right-$left),$button[3])
        }
        # Compare the focused handler's center with the target editor in
        # this same frame. A search field in a different pane is irrelevant.
        if ([math]::Abs($box[0]-$ready[0])+2 -gt $box[2]/2 -or
            [math]::Abs($box[1]-$ready[1])+2 -gt $box[3]/2) {
            $sample.Previous=''
            return $false
        }
        $signature=($box+$button+$ready) -join ','
        $same=$sample.Previous -ceq $signature
        $sample.Previous=$signature
        return $same
    }
    # WM_CHAR is synchronous. Never send characters from the polling loop.
    $probe.Text($Value)
}

function Invoke-DiffMailStep(
    [string] $Control, [string[]] $With=@(), [string[]] $Without=@(),
    [string] $Text, [switch] $Secondary, [switch] $Observe, [switch] $Pending
) {
    $typing=$PSBoundParameters.ContainsKey('Text')
    $checkFocus=$typing -or ($Observe -and $Control -in 'mail-path','am-path','am-approval')
    $required=@($Control)+$With
    if ($checkFocus) {
        # The path stays selected on Back. A click to force focus would
        # collapse that selection and append to the previous path.
        $required+='text-input-ready'
        switch ($Control) {
            'mail-path' {
                $required+='mail-preview','mail-browse','mail-close'
                $Without+='mail-confirm','mail-back','commit-browse'
            }
            'am-path' {
                $required+='am-preview','am-browse','am-close'
                $Without+='am-back','am-approval','am-confirm','patch-close'
            }
            'am-approval' {
                $required+='am-line-0','am-back','am-close'
                $Without+='am-confirm','am-path','am-preview'
            }
            default {throw "Unexpected mail editor $Control"}
        }
    }
    $Without+='plan-cancel','plan-confirm'
    if (!$report.Contains('MailFrames')) {$report['MailFrames']=[Collections.Generic.List[object]]::new()}
    $action=if ($Observe) {'observe'} elseif ($typing) {'input'} elseif ($Secondary) {'right-click'} else {'click'}
    $record=[ordered]@{
        Action=$action; Control=$Control; Required=$required; Excluded=$Without
        SeenBlockers=[ordered]@{}; Polls=0; Target=$null; Handler=$null
    }
    $report.MailFrames.Add($record)
    $sample=@{Previous=''}
    Wait-DiffCheck "mail $action $Control ($($report.MailFrames.Count))" {
        $frame=Get-DiffLayout
        $record.Polls++
        $last=$sample.Previous
        $sample.Previous=''
        if ($Pending -and ($frame.Contains('am-approval') -or (Read-ProbeFile $timing) -match '\tam-rejected\b')) {
            throw "Mail rehearsal ended before the pending cancellation could be observed. See $run."
        }
        $blocked=$false
        foreach ($id in $Without) {
            if ($frame.Contains($id)) {
                $record.SeenBlockers[$id]=$frame[$id]
                $blocked=$true
            }
        }
        if ($blocked) {return $false}
        $client=$probe.ClientSizeDips()
        # Never leave partial positions on the pipeline when a later region
        # is absent. A non-empty array would count as a successful poll.
        $positions=[Collections.Generic.List[string]]::new()
        foreach ($id in $required) {
            $region=$frame[$id]
            if (!$region -or $region.Count -ne 4 -or $region[2] -lt 3 -or $region[3] -lt 3 -or
                $region[0] -lt 0 -or $region[0] -ge $client[0] -or
                $region[1] -lt 0 -or $region[1] -ge $client[1]) {return $false}
            $positions.Add(($region -join ','))
        }
        if ($checkFocus) {
            $field=$frame[$Control]
            $ready=$frame['text-input-ready']
            if ([Math]::Abs($field[0]-$ready[0])+2 -gt $field[2]/2 -or
                [Math]::Abs($field[1]-$ready[1])+2 -gt $field[3]/2) {return $false}
        }
        $sample.Previous=$positions -join '/'
        # The cancel button moves while the rehearsal is in flight. Use its
        # first pending-only frame before the review replaces that panel.
        if (!$Pending -and $last -cne $sample.Previous) {return $false}
        $record.Target=$frame[$Control]
        if ($checkFocus) {$record.Handler=$frame['text-input-ready']}
        return $true
    }
    # No input or clicks in the polling loop. Use only the validated frame.
    if ($Observe) {return}
    if ($typing) {$probe.Text($Text);return}
    $probe.Click($record.Target[0],$record.Target[1],[bool]$Secondary)
    $report.Controls.Add($Control)
}

function Invoke-DiffMailPreview([string] $Control, [string] $Pattern, [int] $Count=1) {
    $failure='\t(mail-failed|am-rejected)\b'
    $before=[regex]::Matches((Read-ProbeFile $timing),$failure).Count
    $path=if ($Control -eq 'mail-preview') {'mail-path'} else {'am-path'}
    Invoke-DiffMailStep $Control -With $path -Without 'am-confirm','mail-confirm'
    Wait-DiffCheck "$Pattern ($Count)" {
        $events=Read-ProbeFile $timing
        if ([regex]::Matches($events,$failure).Count -gt $before) {
            throw "Unexpected rejection of $Control ($Count). See $run."
        }
        [regex]::Matches($events,$Pattern).Count -ge $Count
    }
}

function Wait-MixedReader([hashtable]$Fold,[string]$Stage) {
    # Controls from the settings row and the position of the fold button
    # must be checked in one layout snapshot. Only poll, never repeat a click.
    $sample=@{Previous=''}
    Wait-DiffCheck "stable reader layout $Stage" {
        $v=Get-DiffLayout
        $ids=@($v.Keys -match '^diff-fold-\d+$')
        if (!$ids.Count -or !$v.Contains('diff-settings') -or $v.Contains('diff-inline') -or
            $v.Contains('diff-cr') -or $v.Contains('diff-metadata')) {
            $sample.Previous=''
            return $false
        }
        $key=if ($Fold.ContainsKey('Control')) { $Fold.Control } else { $ids[0] }
        $region=$v[$key]
        $client=$probe.ClientSizeDips()
        if (!$region -or $region.Count -ne 4 -or $region[2] -le 4 -or $region[3] -le 4 -or
            $region[0] -lt 0 -or $region[0] -ge $client[0] -or $region[1] -lt 0 -or $region[1] -ge $client[1]) {
            $sample.Previous=''
            return $false
        }
        $signature=($key,$region[0],$region[1],$region[2],$region[3]) -join ','
        if ($sample.Previous -cne $signature -or
            ($Fold.ContainsKey('Baseline') -and $signature -cne $Fold.Baseline)) {
            $sample.Previous=$signature
            return $false
        }
        $Fold.Control=$key
        $Fold.Baseline=$signature
        $Fold[$Stage]=$region
        return $true
    }
}

function Invoke-ContextChange(
    [string]$Control, [int]$Lines, [int]$Hunks, [string]$Anchor='',
    [switch]$IgnoreCr, [switch]$IgnoreSpace, [switch]$Burst, [switch]$Collapsed
) {
    $before=(Read-ProbeFile $timing).Length
    if ($Burst) {
        $region=(Get-DiffLayout)[$Control]
        if (!$region -or $region[2] -le 4 -or $region[3] -le 4) {throw "Missing step button $Control"}
        # No layout wait between clicks. The second increment must use the
        # live context count even if the previous render still shows 3.
        foreach ($i in 1,2) {
            $probe.Click($region[0],$region[1],$false)
            $report.Controls.Add($Control)
        }
    } else {
        Invoke-DiffButton $Control
    }
    $cr=([bool]$IgnoreCr).ToString().ToLowerInvariant()
    $space=([bool]$IgnoreSpace).ToString().ToLowerInvariant()
    $expected="diff-options-ready lines=$Lines cr=$cr space=$space hunks=$Hunks partial=false"
    $nonDefault=$Lines -ne 3 -or $IgnoreCr -or $IgnoreSpace
    Wait-DiffCheck "$Control at $before $expected $Anchor" {
        $events=Read-ProbeFile $timing
        if ($events.Length -le $before) {return $false}
        $fresh=$events.Substring($before)
        $requests=@($fresh -split '\tdiff-context lines=')
        if ($requests.Count -lt (2+[int][bool]$Burst)) {return $false}
        $last=$requests[-1]
        if (!$last.Contains($expected) -or ($Anchor -and !$last.Contains("diff-context-$Anchor"))) {return $false}
        $v=Get-DiffLayout
        if (!$v.Contains('diff-settings') -or $v.Contains('diff-reset') -ne $nonDefault -or
            $v.Contains('diff-selection-menu') -or $v.Contains('暂存选区') -or $v.Contains('暂存此块')) {return $false}
        if ($Collapsed) {return !$v.Contains('diff-cr') -and $v.Contains('diff-last-change')}
        $v.Contains("diff-context-current-$Lines") -and $v.Contains('diff-last-change') -eq ($Hunks -gt 0)
    }
}

function Select-ContextFile([int]$Index,[int]$Rows) {
    # The previous file also has diff-full. Its handler is invalid as soon
    # as a new file request starts, even if its layout is still on disk.
    $offset=(Read-ProbeFile $timing).Length
    Invoke-DiffButton "file-$Index"
    $sample=@{Previous=''}
    Wait-DiffCheck "new document and original 3-line controls for file-$Index" {
        $events=Read-ProbeFile $timing
        if ($events.Length -le $offset) {return $false}
        $fresh=$events.Substring($offset)
        if ($fresh -notmatch "(?s)\tchange-selection count=1\b.*?\tdiff-ready\b.*?\tdiff-layout rows=$Rows hits=0 " -or
            $fresh.Contains('diff-context-anchor')) {return $false}
        $v=Get-DiffLayout
        $full=$v['diff-full']
        $first=$v['diff-cell-12'] # First hunk after the four hidden patch headers.
        if (!$v.Contains('diff-context-current-3') -or !$v.Contains('diff-last-change') -or
            $v.Contains('diff-reset') -or !$full -or !$first -or $full[2] -le 4 -or $full[3] -le 4) {
            $sample.Previous=''
            return $false
        }
        $position=($full+$first) -join ','
        if ($sample.Previous -cne $position) {
            $sample.Previous=$position
            return $false
        }
        $report["ContextFile$Index"]=@{Rows=$Rows;FullButton=$full;FirstHunk=$first}
        return $true
    }
}

function Test-ContextOptions {
    foreach ($index in 2,3) {
        $rows=if ($index -eq 2) {20} else {7}
        Select-ContextFile $index $rows
        if ($index -eq 2) {
            Invoke-DiffButton 'diff-last-change'
            Wait-DiffEvent 'diff-change 2/2' 2
            $anchor='anchor Left number=19'
            Invoke-ContextChange 'diff-context-more' 4 1 $anchor
            Invoke-ContextChange 'diff-context-less' 3 2 $anchor
            Invoke-ContextChange 'diff-context-more' 5 1 $anchor -Burst
            Invoke-ContextChange 'diff-context-4' 4 1 $anchor
            Invoke-ContextChange 'whitespace' 4 1 $anchor -IgnoreSpace
            Invoke-ContextChange 'diff-original' 4 1 $anchor -IgnoreCr
            Save-ImageFrame 'original-context'
            Invoke-DiffButton 'diff-settings'
            Wait-DiffCheck 'reset remains available with the settings panel closed' {
                $v=Get-DiffLayout
                $v.Contains('diff-reset') -and !$v.Contains('diff-cr') -and !$v.Contains('diff-original')
            }
            Invoke-ContextChange 'diff-reset' 3 2 $anchor -Collapsed
            Invoke-DiffButton 'diff-settings'
            Wait-DiffCheck 'settings show the restored three lines' { (Get-DiffLayout).Contains('diff-context-current-3') }
        } else {
            Invoke-ContextChange 'diff-original' 4 1 -IgnoreCr
            Invoke-DiffButton 'diff-last-change'
            Wait-DiffEvent 'diff-change 1/1'
            Invoke-ContextChange 'whitespace' 4 0 'hidden' -IgnoreSpace -IgnoreCr
            Save-ImageFrame 'hidden-whitespace'
            Invoke-ContextChange 'diff-reset' 3 1 'anchor Left number=2'
        }
    }
}

function Test-ContextSelection([string]$Control,[bool]$DefaultView) {
    Invoke-DiffButton $Control
    $allow=$DefaultView -and !$ReadOnly
    Wait-DiffCheck "selection on $Control exposes local patch actions = $allow" {
        $v=Get-DiffLayout
        $v.Contains('diff-selection-menu') -and ($v.Contains('暂存选区') -eq $allow) -and
            ($v.Contains('暂存此块') -eq $allow)
    }
}

# Export and apply reuse the path field. Only apply offers both targets.
function Send-DiffPatchPath([string]$Value,[switch]$Apply) {
    $required=@('patch-submit','patch-clipboard','patch-close')
    $blocked=@('patch-confirm','input-undo','input-all')
    if ($Apply) { $required+='patch-worktree','patch-index' }
    else { $blocked+='patch-worktree','patch-index' }
    Invoke-PaintedDiffStep 'patch-path' -With $required -Without $blocked
    Invoke-PaintedDiffStep 'patch-path' -With $required -Without $blocked -ObserveOnly -Focused
    $probe.Text($Value)
    # Apply reuses the same editor and geometry for both targets. Observe
    # the edit menu in a *new* frame after typing, then dismiss it without
    # using any clipboard command. Only the next paint can submit this edit.
    $step=$report.Controls.Count
    Invoke-PaintedDiffStep 'patch-path' -With $required -Without $blocked -Focused -Secondary
    Invoke-PaintedDiffStep 'input-all' -With 'input-undo','patch-path','patch-submit' -ObserveOnly
    $probe.Key(27)
    Invoke-PaintedDiffStep 'patch-path' -With $required -Without $blocked -ObserveOnly -Focused
    $view=Get-DiffLayout
    if (!$view['patch-close'] -or !$view['patch-path']) {throw "Patch editor lost after step $step."}
    if (!$report.Contains('PatchForms')) { $report.PatchForms=[Collections.Generic.List[object]]::new() }
    $report.PatchForms.Add([ordered]@{Step=$step; Apply=[bool]$Apply; Field=$view['patch-path']; Close=$view['patch-close']})
}

function Save-TestExport([string]$Destination,[int]$Ordinal) {
    if (Test-Path -LiteralPath $Destination) {throw 'Expected a new patch path.'}
    Send-DiffPatchPath $Destination
    $before=$report.PatchForms[-1]
    $offset=$before.Close[1]-$before.Field[1]
    $start=(Read-ProbeFile $timing).Length
    Invoke-PaintedDiffStep 'patch-submit' -With 'patch-path','patch-clipboard','patch-close' -Without 'patch-worktree','patch-confirm'
    Wait-DiffCheck "patch-saved ($Ordinal)" {
        $log=Read-ProbeFile $timing
        if ($log.Length -le $start) {return $false}
        $fresh=$log.Substring($start)
        if ($fresh -match '\tpatch-failed\b') { throw "Application refused export $Ordinal. See $run" }
        if ($fresh -notmatch '\tpatch-saved\b' -or ![IO.File]::Exists($Destination)) {return $false}
        if ([regex]::Matches($log,'\tpatch-saved\b').Count -ne $Ordinal) {throw "Unexpected save count in $run."}
        # The old close button is still visible when the file is written.
        # Wait for the result message between the field and the buttons.
        $v=Get-DiffLayout
        if (!$v['patch-close'] -or !$v['patch-path'] -or !$v['patch-submit'] -or
            !$v['patch-clipboard'] -or $v.Contains('text-input-ready') -or
            $v['patch-close'][1]-$v['patch-path'][1] -le $offset) {return $false}
        $before.SavedField=$v['patch-path']
        $before.SavedClose=$v['patch-close']
        return $true
    }
}

function Invoke-PatchReview([string]$Expected,[string]$Page) {
    $control=if ($Expected -eq 'patch-checked') {'patch-submit'} else {'patch-confirm'}
    $required=@('patch-close')
    $blocked=@('input-all','input-undo')
    if ($control -eq 'patch-submit') {
        $required+='patch-path','patch-browse'
        $blocked+='patch-confirm'
        if ($Page -eq 'apply') { $required+='patch-worktree','patch-index' }
        else { $blocked+='patch-clipboard','patch-worktree','patch-index' }
    } else { $blocked+='patch-worktree','patch-index','patch-submit','patch-path' }
    $step=$report.Controls.Count
    $start=(Read-ProbeFile $timing).Length
    Invoke-PaintedDiffStep $control -With $required -Without $blocked
    Wait-DiffCheck "first outcome $Expected for $Page at step $step" {
        $log=Read-ProbeFile $timing
        if ($log.Length -le $start) {return $false}
        $fresh=$log.Substring($start)
        $outcomes=[regex]::Matches($fresh,'(?m)\t(patch-[^\r\n]+)\r?$')
        if (!$outcomes.Count) {return $false}
        if ($outcomes.Count -ne 1 -or $outcomes[0].Groups[1].Value -cne $Expected) {
            throw "Unexpected patch event after $control at step $step in $run ($fresh)"
        }
        if ($Expected -in 'patch-applied','patch-restored') {
            $after=$fresh.Substring($outcomes[0].Index+$outcomes[0].Length)
            return $after -match '(?s)\trepository-open\b.*\thistory-complete\b'
        }
        return $true
    }
}

# A byte read may finish before GPUI paints the new toolbar. Check the
# idle state of that exact page, not just a timing event from a prior read.
function Wait-BytePaint([int]$Page,[string]$Format) {
    Wait-DiffCheck "visible byte page $Page in $Format" {
        $frame=Get-DiffLayout
        $frame.Contains("byte-page-$Page") -and $frame.Contains("byte-mode-$Format") -and
            $frame.Contains('byte-mode') -and !$frame.Contains('byte-field')
    }
}

function Wait-ByteResult([ValidateSet('Hit','Error','Summary')][string]$State,[long]$Offset=-1) {
    # The worker logs completion before the toolbar and footer repaint.
    $target=if ($State -eq 'Hit') { "hit at $Offset" } else { $State }
    Wait-DiffCheck "painted byte $target after control $($report.Controls.Count)" {
        $v=Get-DiffLayout
        if (!$v.Contains('byte-field') -or !$v.Contains('byte-submit') -or $v.Contains('byte-cancel')) {return $false}
        switch ($State) {
            'Hit' {return $v.Contains('byte-hit') -and $v.Contains("byte-from-$Offset")}
            'Summary' {return $v.Contains('byte-summary') -and !$v.Contains('byte-hit')}
            'Error' {
                # The error footer is plain text. No result, selection or
                # summary can still be present when it is displayed.
                return $v.Contains('rail-bytes') -and !$v.Contains('byte-hit') -and
                    !$v.Contains('byte-selection') -and !$v.Contains('byte-summary')
            }
        }
    }
}

# Compare the actual painted targets after each completed switch. A click
# sent at the preceding center must still hit the same action after repaint.
function Test-ByteToolbar([int]$Page,[string]$Format) {
    Wait-BytePaint $Page $Format
    $v=Get-DiffLayout
    $buttons=[ordered]@{}
    foreach ($id in 'byte-mode','byte-utf16','byte-jump','byte-search','byte-prev','byte-next') {
        $box=$v[$id]
        if (!$box -and $id -in 'byte-prev','byte-next') {continue}
        if (!$box -or $box.Count -ne 4 -or $box[2] -lt 8 -or $box[3] -lt 8) {
            throw "Missing byte toolbar control $id in $Format"
        }
        $buttons[$id]=$box
    }
    if (!$report.Contains('ByteToolbar')) {$report.ByteToolbar=[Collections.Generic.List[object]]::new()}
    if (!$v.Contains("byte-page-$Page") -or !$v.Contains("byte-mode-$Format") -or
        !$v.Contains('preferences') -or !$v.Contains('activity-open')) {throw 'Page or window anchors changed during capture'}
    $state=[ordered]@{
        Page=$Page;Format=$Format;Buttons=$buttons
        Client=$probe.ClientSizeDips();Scale=$probe.PixelScale()
        Right=$v['preferences'];Bottom=$v['activity-open']
    }
    $report.ByteToolbar.Add($state)
    $baseline=$report.ByteToolbar[0]
    $first=$baseline.Buttons
    if (($buttons.Keys -join ',') -cne ($first.Keys -join ',')) {throw 'Byte toolbar actions changed'}
    # DPI rounding can shift the client itself. Require independent evidence
    # from outside the reader before allowing even one DIP of translation.
    $dx=$buttons['byte-search'][0]-$first['byte-search'][0]
    $dy=$buttons['byte-search'][1]-$first['byte-search'][1]
    $state.Translation=@($dx,$dy)
    if ($dx -or $dy) {
        $windowChanged=$state.Scale -ne $baseline.Scale -or
            ($state.Client -join ',') -cne ($baseline.Client -join ',') -or
            $state.Right[0] -ne $baseline.Right[0] -or $state.Bottom[1] -ne $baseline.Bottom[1]
        if (!$windowChanged -or [Math]::Abs($dx) -gt 1 -or [Math]::Abs($dy) -gt 1) {
            throw "Unexplained byte toolbar movement ($dx,$dy) in $Format on page $Page"
        }
    }
    foreach ($id in $first.Keys) {
        $was=$first[$id]
        $now=$buttons[$id]
        if ($now[2] -ne $was[2] -or $now[3] -ne $was[3] -or
            $now[0]-$was[0] -ne $dx -or $now[1]-$was[1] -ne $dy -or
            [Math]::Abs($now[0]-$was[0])+2 -ge $now[2]/2 -or
            [Math]::Abs($now[1]-$was[1])+2 -ge $now[3]/2) {
            throw "$id moved after changing to $Format on page $Page"
        }
    }
    $report.Checks["stable byte controls $($report.ByteToolbar.Count) $Page $Format"]=$true
}

function Invoke-ByteBurst([string]$Button,[int]$Page,[string]$Format,[switch]$Keyboard) {
    $region=(Get-DiffLayout)[$Button]
    if (!$region -or $region.Length -ne 4 -or $region[2] -lt 5 -or $region[3] -lt 5) {
        throw "No usable $Button in the byte toolbar"
    }
    $prior=[regex]::Matches((Read-ProbeFile $timing),'\tbyte-page page=').Count
    $x=$region[0]
    $probe.Click($x,$region[1],$false)
    $report.Controls.Add($Button)
    if ($Keyboard) {
        $probe.Key(34)
        $report.Controls.Add('PageDown')
    } else {
        $probe.Click($x,$region[1],$false)
        $report.Controls.Add($Button)
    }
    Wait-DiffCheck "burst $Button keyboard=$Keyboard to page $Page in $Format" {
        $done=[regex]::Matches((Read-ProbeFile $timing),'\tbyte-page page=(\d+) format=(\w+)')
        $done.Count -gt $prior -and $done[-1].Groups[1].Value -ceq [string]$Page -and $done[-1].Groups[2].Value -ceq $Format
    }
    Wait-BytePaint $Page $Format
}
function Test-ByteNavigation([int]$LastPage) {
    # All prior search, tail, encoding and side checks have already passed.
    Test-ByteToolbar $LastPage Hex
    Invoke-DiffButton 'byte-mode'
    Test-ByteToolbar $LastPage Utf8
    Invoke-ByteBurst 'byte-mode' $LastPage Hex
    Invoke-DiffButton 'byte-first'
    Test-ByteToolbar 1 Hex
    Invoke-ByteBurst 'byte-next' 3 Hex
    Invoke-ByteBurst 'byte-prev' 1 Hex
    Invoke-DiffButton 'byte-mode'
    Wait-BytePaint 1 Utf8
    Invoke-ByteBurst 'byte-next' 3 Utf8 -Keyboard
    Invoke-ByteBurst 'byte-prev' 1 Utf8
    Invoke-ByteBurst 'byte-utf16' 1 Utf16Be
    Test-ByteToolbar 1 Utf16Be
    Invoke-DiffButton 'byte-mode'
    Wait-BytePaint 1 Hex
    Invoke-DiffButton 'byte-last'
    Wait-BytePaint $LastPage Hex
    Save-ImageFrame 'rapid-tail'
}

function Get-LastPatchRange([string]$Which = 'patch') {
    $all = [regex]::Matches((Read-ProbeFile $scroll),'(?m)^'+$Which+'\t(\d+)\t(\d+)')
    for ($i=$all.Count-1; $i -ge 0; $i--) {
        $a = [int]$all[$i].Groups[1].Value
        $b = [int]$all[$i].Groups[2].Value
        if ($b-$a -gt 1) { return @($a,$b) }
    }
    return @(-1,-1)
}

function Save-ImageFrame([string] $Name) {
    if (!$CaptureImages) { return }
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-DiffCheck "GPU readback for $Name (requires ui-diagnostics)" { !(Test-Path -LiteralPath $flag) }
    $frame = Get-Content -LiteralPath (Join-Path $run 'frame.json') -Raw | ConvertFrom-Json -AsHashtable
    if ($frame.Contains('capture_error')) { throw $frame.capture_error }
    Copy-Item -LiteralPath (Join-Path $run 'scene.png') -Destination (Join-Path $run "$Name.png")
    Copy-Item -LiteralPath (Join-Path $run 'frame.json') -Destination (Join-Path $run "$Name.frame.json")
    Copy-Item -LiteralPath $layout -Destination (Join-Path $run "$Name.layout.json")
}

function Test-NativeMap {
    if (!$CaptureImages) { return }
    $center=(Get-DiffLayout)['media-canvas-2']
    $scale=$probe.PixelScale()
    $map=[Drawing.Bitmap]::new((Join-Path $run 'native-map.png'))
    try {
        # Locate the one alpha-only pixel. The layout probe rounds logical
        # positions to whole pixels before we convert them back to device units.
        $x0=[int][Math]::Round($center[0]*$scale)-200
        $y0=[int][Math]::Round($center[1]*$scale)-100
        $hits=0
        foreach ($x in ($x0+2)..($x0+8)) {
            foreach ($y in ($y0+2)..($y0+8)) {
                if (($map.GetPixel($x,$y).ToArgb() -band 0xffffff) -eq 0xa376f0) {
                    $left=$x-5
                    $top=$y-5
                    $hits++
                }
            }
        }
        if ($hits -ne 1) { throw "Expected exactly one native alpha-only pixel. Found $hits." }
        # Check both sides of exact source boundaries and the transparent corner.
        foreach ($cell in @(
            @(0,0,0x2a3342),@(79,20,0x2a3342),@(80,20,0xf7a137),@(239,139,0xf7a137),
            @(240,139,0x2a3342),@(319,159,0x2a3342),@(320,159,0x2ebb7f),@(399,0,0x2ebb7f),
            @(319,160,0xde4f63),@(0,199,0xde4f63)
        )) {
            $rgb=$map.GetPixel(($left+$cell[0]),($top+$cell[1])).ToArgb() -band 0xffffff
            if ($rgb -ne $cell[2]) { throw "Incorrect native color at ($($cell[0]),$($cell[1])). Got $rgb." }
        }
        if (($map.GetPixel(($left+350),($top+175)).ToArgb() -band 0xffffff) -notin 0x222933,0x303946) {
            throw 'The absent corner was not left transparent.'
        }
        $report.Checks['1:1 GPU pixels match the top-left aligned RGBA map'] = $true
    } finally { $map.Dispose() }
}

function Test-ImageDrag([string] $Control,[int] $Distance,[double] $Zoom = 0) {
    Wait-DiffCheck "visible $Control" { (Get-DiffLayout).Contains($Control) }
    $box=(Get-DiffLayout)[$Control]
    $end=$box[0]+$Distance
    $probe.Pointer(0x200,$box[0],$box[1],0)
    $probe.Pointer(0x201,$box[0],$box[1],1)
    [Threading.Thread]::Sleep(85)
    $probe.Pointer(0x200,$end,$box[1],1)
    [Threading.Thread]::Sleep(85)
    $probe.Pointer(0x202,$end,$box[1],0)
    $report.Controls.Add($Control)
    if ($Zoom -gt 0) {
        $report.ScreenScale=$probe.PixelScale()
        $expected=$Distance*$report.ScreenScale/$Zoom
        Wait-DiffCheck 'drag matches DPI and source pixel scale' {
            $m=[regex]::Match((Read-ProbeFile $timing),'media-pan x=([0-9.]+) y=0\.00')
            $m.Success -and [math]::Abs([double]$m.Groups[1].Value-$expected) -le (1.01/$Zoom)
        }
    }
}

function Test-TextFrames {
    if (!$CaptureImages) { return }
    Add-Type -AssemblyName System.Drawing
    # Compare painted pixels only inside measured source cells. The frame
    # clock, window title and hover state elsewhere must not affect the test.
    foreach ($name in 'inline-on','narrow-search','horizontal-tail','wrapped-tail') {
        $layoutData=Get-Content (Join-Path $run "$name.layout.json") -Raw | ConvertFrom-Json -AsHashtable
        $scale=(Get-Content (Join-Path $run "$name.frame.json") -Raw | ConvertFrom-Json).scale
        $bitmap=[Drawing.Bitmap]::new((Join-Path $run "$name.png"))
        $plain=$null
        try {
            if ($name -eq 'inline-on') { $plain=[Drawing.Bitmap]::new((Join-Path $run 'inline-off.png')) }
            $counts=@{Current=0;Other=0;Left=0;Right=0}
            foreach ($key in $layoutData.Keys -match '^diff-cell-\d+$') {
                $box=$layoutData[$key]
                $column=([int]($key -replace '^diff-cell-','')) % 3
                $x0=[int](($box[0]-$box[2]/2+4)*$scale)
                $x1=[int](($box[0]+$box[2]/2-4)*$scale)
                $y0=[int](($box[1]-$box[3]/2+2)*$scale)
                $y1=[int](($box[1]+$box[3]/2-2)*$scale)
                for ($y=$y0; $y -lt $y1; $y+=3) {
                    for ($x=$x0; $x -lt $x1; $x+=3) {
                        $pixel=$bitmap.GetPixel($x,$y).ToArgb()
                        if ($null -ne $plain) {
                            if ($pixel -ne $plain.GetPixel($x,$y).ToArgb()) {
                                if ($column -eq 1) { $counts.Left++ }
                                if ($column -eq 2) { $counts.Right++ }
                            }
                        } elseif (($pixel -band 0xffffff) -eq 0xffae51) { $counts.Current++ }
                        elseif (($pixel -band 0xffffff) -eq 0xf3de90) { $counts.Other++ }
                    }
                }
            }
            if ($null -ne $plain) {
                if ($counts.Left -lt 8 -or $counts.Right -lt 8) {throw 'Inline toggling must repaint both sides.'}
            } elseif (!$counts.Current -or ($name -eq 'narrow-search' -and !$counts.Other)) {
                throw "Expected search highlight missing from the actual text viewport in $name."
            }
            $report.Checks["verified visible text pixels in $name"]=$true
        } finally {
            if ($null -ne $plain) { $plain.Dispose() }
            $bitmap.Dispose()
        }
    }
}

function Invoke-SourceDrag([string]$From,[string]$To,[int]$FromOffset,[int]$ToOffset,[switch]$ReleaseOnMove,[Collections.IDictionary]$Snapshot) {
    if ($null -ne $Snapshot) {
        $v=$Snapshot.Cells
    } else {
        Wait-DiffCheck "source rows painted $From to $To" {
            $v=Get-DiffLayout
            $v.Contains($From) -and $v.Contains($To) -and
              $v[$From][3] -ge 12 -and $v[$To][3] -ge 12
        }
        $v=Get-DiffLayout
    }
    $a=$v[$From]
    $b=$v[$To]
    $x=[int]($a[0]-$a[2]/2+$FromOffset)
    $end=[int]($b[0]-$b[2]/2+$ToOffset)
    $probe.Pointer(0x200,$x,$a[1],0)
    $probe.Pointer(0x201,$x,$a[1],1)
    if ($null -ne $Snapshot) { $Snapshot.DownDip=@($x,$a[1]) }
    [Threading.Thread]::Sleep(80)
    $probe.Pointer(0x200,$end,$b[1],1)
    if (!$ReleaseOnMove) { [Threading.Thread]::Sleep(80) }
    $probe.Pointer(0x202,$end,$b[1],0)
    if ($null -ne $Snapshot) { $Snapshot.UpDip=@($end,$b[1]) }
    $report.Controls.Add("$From -> $To")
}

function Show-SourceMenu([string]$Row,[int]$Offset) {
    $v=(Get-DiffLayout)[$Row]
    if (!$v) { throw "Expected visible source row $Row" }
    $probe.Click([int]($v[0]-$v[2]/2+$Offset),$v[1],$true)
    $report.Controls.Add("$Row right")
    Wait-DiffCheck "text menu on $Row" {
        $keys=Get-DiffLayout
        $keys.Contains('diff-copy-text') -and !$keys.Contains('file-stage') -and !$keys.Contains('file-discard')
    }
}

function Test-SourceHighlight([string]$Name,[int]$Side) {
    if (!$CaptureImages) { return }
    Add-Type -AssemblyName System.Drawing
    $scale=(Get-Content -LiteralPath (Join-Path $run "$Name.frame.json") -Raw | ConvertFrom-Json).scale
    $cells=Get-Content -LiteralPath (Join-Path $run "$Name.layout.json") -Raw | ConvertFrom-Json -AsHashtable
    $bitmap=[Drawing.Bitmap]::new((Join-Path $run "$Name.png"))
    try {
        foreach($id in 25,26,28,29) {
            $box=$cells["diff-cell-$id"]
            if (!$box) { throw "Source cell $id missing in $Name." }
            $x0=[int](($box[0]-$box[2]/2+75)*$scale)
            $x1=[int](($box[0]+$box[2]/2-4)*$scale)
            $y0=[int](($box[1]-$box[3]/2+2)*$scale)
            $y1=[int](($box[1]+$box[3]/2-2)*$scale)
            $hits=0
            for ($x=$x0; $x -lt $x1; $x+=3) {
                for ($y=$y0; $y -lt $y1; $y+=3) {
                    if (($bitmap.GetPixel($x,$y).ToArgb() -band 0xffffff) -in 0x295e99,0x2265b1) { $hits++ }
                }
            }
            if (($id%3 -eq $Side) -ne ($hits -gt 8)) {throw "Incorrect side highlighted in $Name cell $id ($hits sampled)."}
        }
        $report.Checks["both source rows highlighted on one side only in $Name"]=$true
    } finally { $bitmap.Dispose() }
}

function Test-SyntaxFrame([string]$Name) {
    if (!$CaptureImages) {return}
    Add-Type -AssemblyName System.Drawing
    $offsets=Get-Content -LiteralPath (Join-Path $run "$Name-on.layout.json") -Raw | ConvertFrom-Json -AsHashtable
    $scale=(Get-Content -LiteralPath (Join-Path $run "$Name-on.frame.json") -Raw | ConvertFrom-Json).scale
    $colors=[Drawing.Bitmap]::new((Join-Path $run "$Name-on.png"))
    $plain=[Drawing.Bitmap]::new((Join-Path $run "$Name-off.png"))
    try {
        $changed=0
        foreach ($id in $offsets.Keys -match '^diff-cell-\d+$') {
            if (([int]($id -replace '^diff-cell-',''))%3 -ne 2) {continue}
            $cell=$offsets[$id]
            $left=[int](($cell[0]-$cell[2]/2+75)*$scale)
            $right=[int](($cell[0]+$cell[2]/2-4)*$scale)
            $top=[int](($cell[1]-$cell[3]/2+2)*$scale)
            $bottom=[int](($cell[1]+$cell[3]/2-2)*$scale)
            for ($x=$left; $x -lt $right; $x+=3) {
                for ($y=$top; $y -lt $bottom; $y+=3) {
                    if ($colors.GetPixel($x,$y).ToArgb() -ne $plain.GetPixel($x,$y).ToArgb()) { $changed++ }
                }
            }
        }
        if ($changed -lt 12) {throw "No visible syntax marks in $Name source cells."}
        $report.Checks["syntax colors affected source text for $Name"]=$true
    } finally { $colors.Dispose();$plain.Dispose() }
}

function Test-TextDrag {
    # The current viewport may differ across window sizes and themes.
    # Use only actual measured text rows, never guessed screen coordinates.
    $regions = Get-DiffLayout
    $cells = @($regions.Keys | Where-Object {
        $_ -match '^diff-cell-\d+$' -and $regions[$_][2] -gt 180 -and $regions[$_][3] -gt 12
    } | Sort-Object { $regions[$_][1] })
    if (!$cells.Count) { throw 'No instrumented visible Diff cells.' }
    $id = $cells[[int][math]::Floor($cells.Count/2)]
    $box = $regions[$id]
    $x = [int]($box[0]-$box[2]*0.46)
    $end = [int]($box[0]+$box[2]*0.37)
    $probe.Pointer(0x200,$x,$box[1],0)
    $probe.Pointer(0x201,$x,$box[1],1)
    [Threading.Thread]::Sleep(90)
    $probe.Pointer(0x200,$end,$box[1],1)
    [Threading.Thread]::Sleep(90)
    $probe.Pointer(0x202,$end,$box[1],0)
    $report.Controls.Add($id)
    Wait-DiffEvent 'diff-text-selected'
}

try {
    if ($Case -eq 'Reader') { $argument = '--demo' }
    else {
        New-DiffFixture
        $argument = $repo
        $report.HeadBefore = Invoke-SampleGit @('rev-parse','HEAD')
        $report.StatusBefore = Invoke-SampleGit @('status','--porcelain=v1','-z')
        if ($Case -eq 'ImageLfs' -and ($report.StatusBefore -or (Test-Path -LiteralPath (Join-Path $repo 'filter-ran')))) {
            throw 'Fixture status was not clean before the preview test.'
        }
    }
    $start = New-DiffProcess $exe
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $start.Environment['REVGROVE_TIMINGS'] = $timing
    $start.Environment['REVGROVE_DATA_DIR'] = $data
    $start.Environment['REVGROVE_SCROLL_TRACE'] = $scroll
    if ($CaptureImages) { $start.Environment['REVGROVE_DIAGNOSTICS_DIR'] = $run }
    if ($ReadOnly) { $probe.Start($start,$argument,$true) }
    else { $probe.Start($start,$argument) }
    $null = $probe.Child.Handle
    Wait-DiffEvent '\tdiff-ready'
    Wait-DiffEvent '\thistory-complete'
    Wait-DiffCheck 'layout painted' { $probe.OwnsWindow() -and (Get-DiffLayout).Count -gt 0 }
    switch ($Case) {
        'Reader' {
            Wait-DiffEvent 'diff-layout rows=50004 '
            $probe.Key(0x72) # F3
            Wait-DiffEvent 'diff-find-open'
            Send-DiffFieldText Find 'visible_row'
            # Send F3 immediately. A partial query can also have 10,000
            # matches, so that count alone must not drive navigation.
            $probe.Key(0x72)
            Wait-DiffEvent 'hits=10000 '
            Wait-DiffEvent 'diff-match 2'
            Invoke-DiffButton '仅匹配行'
            Wait-DiffEvent 'rows=10000 hits=10000 .*filter=true'
            Send-DiffFieldText Find '(12346)'
            Wait-DiffEvent 'rows=1 hits=1 '
            $probe.Key(0x1b)
            Wait-DiffEvent 'diff-panel-closed'
            Invoke-DiffButton '跳行'
            Wait-DiffEvent 'diff-jump-open'
            Send-DiffFieldText Jump '40000'
            $probe.Key(0x0d)
            Wait-DiffEvent 'diff-jump-ok'
            Wait-DiffCheck 'source line 40000 visible' {
                $range = Get-LastPatchRange
                $range[0] -le 40003 -and $range[1] -gt 40003
            }
            Invoke-DiffButton 'diff-wrap'
            Wait-DiffEvent 'wrap=true'
            Invoke-DiffButton '单栏'
            Wait-DiffEvent 'unified=true wrap=true'
            Wait-DiffCheck 'unified rows painted' {
                $positions = Get-LastPatchRange
                $positions[0] -gt 45000 -and $positions[1] -gt $positions[0]
            }
            Test-TextDrag
        }
        'Detail' {
            Wait-DiffEvent 'diff-layout rows='
            Invoke-DiffButton 'diff-map'
            Wait-DiffEvent 'diff-map row='
            Wait-DiffCheck 'map click centers a new visible range' {
                $trace=[regex]::Match((Read-ProbeFile $timing),'diff-map row=(\d+)')
                $target=[int]$trace.Groups[1].Value
                $range=Get-LastPatchRange
                $range[0] -gt 2 -and $range[0] -le $target -and $range[1] -gt $target
            }
            $map = (Get-DiffLayout)['diff-map']
            $probe.Pointer(0x201,$map[0],$map[1],1)
            [Threading.Thread]::Sleep(110)
            $probe.Pointer(0x200,$map[0],[int]($map[1]+$map[3]*0.36),1)
            [Threading.Thread]::Sleep(110)
            $probe.Pointer(0x202,$map[0],[int]($map[1]+$map[3]*0.36),0)
            Wait-DiffCheck 'drag map towards end' { (Get-LastPatchRange)[1] -gt 70 }
            Resize-DiffWindow 980 760
            Wait-DiffCheck 'compact reader painted' {
                $ui=Get-DiffLayout
                $ui.Contains('diff-map') -and $ui['diff-map'][0] -lt $map[0]
            }
            Invoke-DiffButton 'diff-settings'
            $styleBurst={
                param([string]$Name,[array]$Steps)
                $paint=@{Previous=''}
                Wait-DiffCheck "stable style buttons for $Name" {
                    $v=Get-DiffLayout
                    $client=$probe.ClientSizeDips()
                    $positions=foreach ($step in $Steps) {
                        $box=$v[$step[0]]
                        if (!$box -or $box.Count -ne 4 -or $box[2] -lt 5 -or $box[3] -lt 5 -or
                            $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {
                            $paint.Previous=''
                            return $false
                        }
                        $box -join ','
                    }
                    $key=$positions -join '/'
                    if ($paint.Previous -cne $key) {
                        $paint.Previous=$key
                        return $false
                    }
                    $paint.Frame=$v
                    return $true
                }
                # Resolve all targets against the same paint. No sleeps,
                # observations or retries between the actual click messages.
                $pattern='\tdiff-style ([^\r\n]+)'
                $before=[regex]::Matches((Read-ProbeFile $timing),$pattern).Count
                foreach ($step in $Steps) {
                    $box=$paint.Frame[$step[0]]
                    $probe.Click($box[0],$box[1],$false)
                    $report.Controls.Add($step[0])
                }
                Wait-DiffCheck "each edit retained in order for $Name" {
                    $changes=[regex]::Matches((Read-ProbeFile $timing),$pattern)
                    if ($changes.Count -lt $before+$Steps.Count) {return $false}
                    if ($changes.Count -ne $before+$Steps.Count) {throw "Unexpected extra style edit for $Name"}
                    for ($i=0;$i -lt $Steps.Count;$i++) {
                        $actual=$changes[$before+$i].Groups[1].Value
                        if ($actual -cne $Steps[$i][1]) {
                            throw "Style mismatch for $Name after $($Steps[$i][0]) with $actual"
                        }
                    }
                    return $true
                }
            }
            & $styleBurst 'repeated tab width increments' @(
                @('diff-tab-up','size=13 tabs=5 whitespace=false endings=false map=true inline=true'),
                @('diff-tab-up','size=13 tabs=6 whitespace=false endings=false map=true inline=true')
            )
            & $styleBurst 'alternating tab width and spaces' @(
                @('diff-tab-down','size=13 tabs=5 whitespace=false endings=false map=true inline=true'),
                @('diff-spaces','size=13 tabs=5 whitespace=true endings=false map=true inline=true'),
                @('diff-tab-down','size=13 tabs=4 whitespace=true endings=false map=true inline=true'),
                @('diff-spaces','size=13 tabs=4 whitespace=false endings=false map=true inline=true')
            )
            foreach ($id in 'diff-font-up','diff-tab-up','diff-spaces','diff-endings','diff-inline') {
                Invoke-DiffButton $id
            }
            Wait-DiffEvent 'diff-style size=14 tabs=5 whitespace=true endings=true map=true inline=false'
            Invoke-DiffButton 'diff-overview'
            Wait-DiffCheck 'hidden map' { !(Get-DiffLayout).Contains('diff-map') }
            Invoke-DiffButton 'diff-overview'
            Wait-DiffCheck 'restored map' { (Get-DiffLayout).Contains('diff-map') }
            Invoke-DiffButton 'diff-settings'
            Wait-DiffCheck 'font change resized real rows' {
                $ui=Get-DiffLayout
                @($ui.Keys | Where-Object { $_ -match '^diff-cell-\d+$' -and $ui[$_][3] -ge 23 }).Count -gt 0
            }
            $readingSaved={
                $cfg = Read-ProbeFile (Join-Path $data 'session.json')
                if (!$cfg){return $false}
                $saved = ($cfg | ConvertFrom-Json).choices.reading
                $saved.font_size -eq 14 -and $saved.tab_width -eq 5 -and $saved.whitespace -and
                    $saved.endings -and $saved.minimap -and !$saved.inline
            }
            Wait-DiffCheck 'reader settings persisted' $readingSaved
            Resize-DiffWindow 1490 940
            Invoke-DiffButton 'preferences'
            Invoke-DiffButton 'reading-page'
            & $styleBurst 'preference step and explicit visibility' @(
                @('pref-tab-plus','size=14 tabs=6 whitespace=true endings=true map=true inline=false'),
                @('pref-no-whitespace','size=14 tabs=6 whitespace=false endings=true map=true inline=false'),
                @('pref-tab-minus','size=14 tabs=5 whitespace=false endings=true map=true inline=false'),
                @('pref-whitespace','size=14 tabs=5 whitespace=true endings=true map=true inline=false')
            )
            Invoke-DiffButton 'prefs-close'
            Wait-DiffCheck 'reading preferences closed before local review' {
                $v=Get-DiffLayout
                !$v.Contains('reading-page') -and $v.Contains('local') -and $v.Contains('diff-settings')
            }
            Wait-DiffCheck 'reading preference burst preserved toolbar settings on disk' $readingSaved
            Invoke-DiffButton 'local'
            Wait-DiffEvent 'local-open'
            Wait-DiffCheck 'local context controls' {
                $ui = Get-DiffLayout
                $ui.Contains('暂存文件') -and ($ui.Keys -match '^diff-fold-\d+$').Count -gt 0
            }
            $fold = @((Get-DiffLayout).Keys -match '^diff-fold-\d+$' | Sort-Object { [int]($_ -replace '^.*-','') })[0]
            Invoke-DiffButton $fold
            Wait-DiffEvent 'diff-folded groups=1 visible='
            Wait-DiffCheck 'visible cut' { @((Get-DiffLayout).Keys -match '^diff-expand-\d+$').Count -gt 0 }
            $right=@((Get-DiffLayout).Keys -match '^diff-cell-\d+$' |
                Where-Object { ([int]($_ -replace '^.*-','')) % 3 -eq 2 } |
                Sort-Object { [int]($_ -replace '^.*-','') })
            Invoke-DiffButton $right[3]
            Wait-DiffCheck 'folded selection cannot stage hidden content' {
                $ui=Get-DiffLayout
                $ui.Contains('暂存文件') -and !$ui.Contains('暂存选区') -and !$ui.Contains('暂存此块')
            }
            $expand = @((Get-DiffLayout).Keys -match '^diff-expand-\d+$')[0]
            Invoke-DiffButton $expand
            Wait-DiffCheck 'context restored' { @((Get-DiffLayout).Keys -match '^diff-expand-\d+$').Count -eq 0 }
            Invoke-DiffButton $right[3]
            Wait-DiffCheck 'contiguous file row is available for review' {
                $ui=Get-DiffLayout
                $ui.Contains('暂存选区') -and $ui.Contains('暂存此块')
            }
            Invoke-DiffButton $fold
            Wait-DiffEvent 'diff-folded groups=1 visible=' 2
            Invoke-DiffButton '查找'
            Send-DiffFieldText Find 'hidden_context'
            Wait-DiffEvent 'hits=1 '
            Invoke-DiffButton 'leave-diff-input'
            Wait-DiffCheck 'search result keeps its source context open' {
                $ui=Get-DiffLayout
                $ui.Contains($fold) -and @($ui.Keys -match '^diff-expand-\d+$').Count -eq 0
            }
            Invoke-DiffButton 'diff-wrap'
            Wait-DiffEvent 'wrap=true'
            Invoke-DiffButton '单栏'
            Wait-DiffEvent 'unified=true wrap=true'
            Test-TextDrag
        }
        'MailImport' {
            $mailbox=Join-Path $run '中文邮件 [2].mbox'
            $original=[IO.File]::ReadAllBytes($mailbox)
            $unchanged={
                if ((Invoke-SampleGit @('show-ref')) -cne $report.SourceRefs -or
                    (Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash -cne $report.IndexBefore -or
                    (Invoke-SampleGit @('status','--porcelain=v1','-z')) -or
                    (Test-Path -LiteralPath (Join-Path $repo '.git/rebase-apply'))) {throw 'Source repository changed before approval.'}
            }
            Invoke-DiffMailStep 'patch-tools' -Without 'patch-close','am-close'
            Wait-DiffEvent 'patch-dialog'
            if ($ReadOnly) {
                Wait-DiffCheck 'read-only window cannot start am' {
                    $v=Get-DiffLayout
                    $v.Contains('patch-export') -and !$v.Contains('patch-mail-import') -and !$v.Contains('patch-apply')
                }
                Invoke-DiffMailStep 'patch-close' -With 'patch-export' -Without 'patch-mail-import','patch-apply'
                Invoke-DiffMailStep 'patch-tools' -Observe -Without 'patch-close','am-close'
                & $unchanged
                break
            }
            Invoke-DiffMailStep 'patch-mail-import' -With 'patch-export','patch-close' -Without 'am-close'
            Wait-DiffEvent 'am-open'
            Invoke-DiffMailStep 'am-path' -Text $mailbox
            Invoke-DiffMailStep 'am-preview' -With 'am-path','am-close'
            Invoke-DiffMailStep 'am-close' -Pending -Without 'am-path','am-preview','am-approval','am-back','am-confirm'
            Wait-DiffCheck 'cancelled rehearsal does not leave an am window' {
                $v=Get-DiffLayout
                $v.Contains('patch-tools') -and !$v.Contains('am-close') -and !$v.Contains('patch-close')
            }
            & $unchanged
            Invoke-DiffMailStep 'patch-tools' -Without 'patch-close','am-close'
            Invoke-DiffMailStep 'patch-mail-import' -With 'patch-export','patch-close' -Without 'am-close'
            Wait-DiffEvent 'am-open' 2
            Invoke-DiffMailStep 'am-path' -Text $mailbox
            $review={
                param([int] $N)
                Invoke-DiffMailPreview 'am-preview' 'am-ready commits=2 files=2 tip=' $N
                Wait-DiffCheck "approval $N requires exact phrase" {
                    $v=Get-DiffLayout
                    $v.Contains('am-line-0') -and $v.Contains('am-approval') -and !$v.Contains('am-confirm')
                }
                & $unchanged
                $matches=[regex]::Matches((Read-ProbeFile $timing),'am-ready commits=2 files=2 tip=([0-9a-f]{10})')
                if ($matches.Count -ne $N) {throw 'Unexpected rehearsal count.'}
                return $matches[$N-1].Groups[1].Value
            }
            $null=& $review 1
            Invoke-DiffMailStep 'am-approval' -Text 'wrong'
            $probe.Key(0x0d)
            & $unchanged
            if ((Get-DiffLayout).Contains('am-confirm')) {throw 'Wrong confirmation unlocked apply.'}
            $report.Checks['wrong approval and Enter leave source unchanged']=$true
            Invoke-DiffMailStep 'am-back' -With 'am-approval','am-line-0' -Without 'am-confirm','am-path'
            Wait-DiffEvent 'am-back'
            Invoke-DiffMailStep 'am-path' -Text $mailbox
            $tip=& $review 2
            Invoke-DiffMailStep 'am-approval' -Text "AM 2 $tip"
            Wait-DiffCheck 'stale exercise has a valid prior approval' { (Get-DiffLayout).Contains('am-confirm') }
            [IO.File]::WriteAllText($mailbox,'changed after review')
            Invoke-DiffMailStep 'am-confirm' -With 'am-approval','am-back','am-line-0' -Without 'am-preview'
            Wait-DiffEvent 'am-refused'
            Invoke-DiffMailStep 'am-path' -Observe
            & $unchanged
            $report.Checks['stale mailbox rejected before creating a reference']=$true
            [IO.File]::WriteAllBytes($mailbox,$original)
            $tip=& $review 3
            Save-ImageFrame 'am-review'
            Invoke-DiffMailStep 'am-approval' -Text "AM 2 $tip"
            Wait-DiffCheck 'confirmation enabled for final frozen preview' { (Get-DiffLayout).Contains('am-confirm') }
            $probe.Key(0x0d)
            & $unchanged
            Save-ImageFrame 'am-approval'
            Invoke-DiffMailStep 'am-confirm' -With 'am-approval','am-back','am-line-0' -Without 'am-preview'
            Wait-DiffEvent 'am-published'
            Invoke-DiffMailStep 'am-close' -Observe -Without 'am-confirm','am-back','am-approval','am-path'
            Save-ImageFrame 'am-success'
            Invoke-DiffMailStep 'am-close' -Without 'am-confirm','am-back','am-approval','am-path'
            Invoke-DiffMailStep 'patch-tools' -Observe -Without 'am-close','patch-close'
            if ((Invoke-SampleGit @('rev-parse','HEAD^{tree}')) -cne $report.ExpectedTree -or
                (Invoke-SampleGit @('rev-parse','HEAD~2')) -cne $report.HeadBefore -or
                !(Invoke-SampleGit @('rev-parse','HEAD')).StartsWith($tip) -or
                (Invoke-SampleGit @('branch','--show-current')) -cne 'main' -or
                (Invoke-SampleGit @('for-each-ref','--format=%(objectname)','refs/heads/revgrove/recovery')) -cne $report.HeadBefore -or
                (Test-Path -LiteralPath (Join-Path $repo '.git/rebase-apply'))) {throw 'Mail append did not preserve the approved tree, base, branch and recovery point.'}
            $message=Invoke-SampleGit @('show','-s','--format=%an%n%ae%n%cn%n%B','HEAD~1')
            if ($message -cne (@('真实样本','sender@example.invalid','本地开发者','第一封邮件','','保留中文正文') -join [char]10)) { throw 'Author, committer or full message changed.' }
            $report.Checks['two approved commits preserve tree, author, developer and body']=$true
            $report.Checks['recovery ref and no source am state']=$true
        }
        'MailPatch' {
            $single=Join-Path $run '单条 [中文].patch'
            $series=Join-Path $run '历史 系列.mbox'
            $taken=Join-Path $run '目标竞争.patch'
            $back=Join-Path $run '返回修改.patch'
            $menu={
                # The history rows are still painted underneath the modal.
                # Wait for a stable, unobstructed row in single-select mode.
                $cover='mail-close','mail-commit-0','mail-path','mail-preview','mail-confirm','mail-back',
                    'commit-browse','commit-mail','history-mark-all','patch-close','am-close'
                Invoke-DiffMailStep 'commit-1' -Secondary -With 'history-select' -Without $cover
                Wait-DiffCheck 'commit menu is open' {
                    $frame=Get-DiffLayout
                    $frame.Contains('commit-browse') -and !$frame.Contains('mail-close') -and !$frame.Contains('mail-commit-0')
                }
            }
            & $menu
            if ($ReadOnly) {
                if ((Get-DiffLayout).Contains('commit-mail')) { throw 'Single mail export enabled in read-only mode.' }
                $probe.Key(0x1b)
                Invoke-DiffMailStep 'history-select' -Without 'commit-browse','commit-mail','mail-close'
                Wait-DiffCheck 'read-only selection does not offer export' {
                    $v=Get-DiffLayout
                    $v.Contains('history-mark-copy') -and !$v.Contains('history-mark-mail')
                }
                if (Test-Path "$data/session.json") { throw 'A read-only export session was saved.' }
                $report.Checks['mail export did not create shared settings']=$true
                break
            }
            Invoke-DiffMailStep 'commit-mail' -With 'commit-browse' -Without 'mail-close'
            Wait-DiffEvent 'mail-open'
            Invoke-DiffMailStep 'mail-path' -Text $taken
            Invoke-DiffMailPreview 'mail-preview' 'mail-ready commits=1 files=1 '
            Wait-DiffCheck 'preview lists the source commit and changed file' {
                $v=Get-DiffLayout
                $v.Contains('mail-commit-0') -and $v.Contains('mail-file-1') -and $v.Contains('mail-confirm') -and !$v.Contains('mail-path')
            }
            $probe.Key(0x0d)
            if (Test-Path -LiteralPath $taken) {throw 'Enter bypassed the explicit mail export confirmation.'}
            [IO.File]::WriteAllText($taken,'competing writer')
            Invoke-DiffMailStep 'mail-confirm' -With 'mail-back','mail-file-1','mail-close' -Without 'mail-path','mail-preview'
            Wait-DiffEvent 'mail-failed'
            if ([IO.File]::ReadAllText($taken) -cne 'competing writer') { throw 'An external target was overwritten.' }
            $report.Checks['competing target wins after preview']=$true
            Invoke-DiffMailStep 'mail-close' -With 'mail-path','mail-preview' -Without 'mail-confirm','mail-back'
            & $menu
            Invoke-DiffMailStep 'commit-mail' -With 'commit-browse' -Without 'mail-close'
            Wait-DiffEvent 'mail-open' 2
            Invoke-DiffMailStep 'mail-path' -Text $back
            Invoke-DiffMailPreview 'mail-preview' 'mail-ready commits=1 files=1 ' 2
            Invoke-DiffMailStep 'mail-back' -With 'mail-file-1','mail-confirm' -Without 'mail-preview','mail-path'
            Wait-DiffEvent 'mail-back'
            if (Test-Path -LiteralPath $back) { throw 'Returning from preview wrote an output.' }
            Invoke-DiffMailStep 'mail-path' -Text $single
            Invoke-DiffMailPreview 'mail-preview' 'mail-ready commits=1 files=1 ' 3
            Invoke-DiffMailStep 'mail-confirm' -With 'mail-back','mail-file-1','mail-close' -Without 'mail-path','mail-preview'
            Wait-DiffEvent 'mail-saved'
            $wanted=Invoke-SampleGit @('rev-parse','HEAD~1')
            $one=[IO.File]::ReadAllText($single)
            if (!$one.StartsWith("From $wanted ") -or !$one.Contains('GIT binary patch')) {throw 'The single export used another commit or omitted its binary diff.'}
            $report.Checks['single right-click commit identity and binary bytes']=$true
            Invoke-DiffMailStep 'mail-close' -With 'mail-commit-0' -Without 'mail-confirm','mail-preview','mail-path','mail-back'
            Invoke-DiffMailStep 'history-select' -Without 'mail-close','mail-commit-0','commit-browse'
            Invoke-DiffMailStep 'history-mark-all' -With 'history-mark-copy' -Without 'mail-close','mail-commit-0'
            Invoke-DiffMailStep 'history-mark-mail' -With 'history-mark-replay','history-mark-all' -Without 'mail-close','mail-commit-0'
            Wait-DiffEvent 'mail-open' 3
            Invoke-DiffMailStep 'mail-path' -With 'mail-commit-2' -Text $series
            Save-ImageFrame 'mail-input'
            Invoke-DiffMailPreview 'mail-preview' 'mail-ready commits=3 files=3 '
            Wait-DiffCheck 'all messages and paths are visible before publication' {
                $v=Get-DiffLayout
                $v.Contains('mail-commit-2') -and $v.Contains('mail-file-5') -and $v.Contains('mail-confirm')
            }
            Save-ImageFrame 'mail-review'
            if (Test-Path -LiteralPath $series) {throw 'Preview wrote the series.'}
            Invoke-DiffMailStep 'mail-confirm' -With 'mail-file-5','mail-back','mail-close' -Without 'mail-preview','mail-path'
            Wait-DiffEvent 'mail-saved' 2
            Invoke-DiffMailStep 'mail-close' -With 'mail-commit-2' -Without 'mail-confirm','mail-preview','mail-path','mail-back'
            # Remove the middle commit. The exporter must not fill a gap with
            # an unselected commit or silently fall back to a different tip.
            Invoke-DiffMailStep 'commit-1' -With 'history-mark-mail' -Without 'mail-close','mail-commit-0','commit-browse'
            Invoke-DiffMailStep 'history-mark-mail' -With 'history-mark-replay','history-mark-all' -Without 'mail-close','mail-commit-0'
            Wait-DiffEvent 'mail-open' 4
            $gap=Join-Path $run '不连续.patch'
            Invoke-DiffMailStep 'mail-path' -With 'mail-commit-1' -Without 'mail-commit-2' -Text $gap
            Invoke-DiffMailStep 'mail-preview' -With 'mail-path','mail-close' -Without 'mail-confirm'
            Wait-DiffEvent 'mail-failed' 2
            if ((Test-Path -LiteralPath $gap) -or (Get-DiffLayout).Contains('mail-confirm')) {
                throw 'Sparse history selection can publish an incorrect series.'
            }
            $report.Checks['no inferred commits or sparse export']=$true
            Invoke-DiffMailStep 'mail-close' -With 'mail-path','mail-preview' -Without 'mail-confirm','mail-back'
            Invoke-DiffMailStep 'history-mark-mail' -Observe -Without 'mail-close','mail-commit-0'
            $bytes=[IO.File]::ReadAllBytes($series)
            if ([Text.Encoding]::UTF8.GetString($bytes).Contains('尚未提交的修改')) { throw 'Mail export included a worktree edit.' }
            # Re-import only the bytes just generated from this controlled
            # fixture. The receiver has an empty template and no remote.
            $receiver=Join-Path $run 'receiver'
            $null=Invoke-SampleGit @('init','-q','-b','main',$receiver)
            $null=Invoke-SampleGit @('-C',$receiver,'-c','core.longpaths=true','am','--no-gpg-sign','--',$series)
            $commits=Invoke-SampleGit @('-C',$receiver,'rev-list','--count','HEAD')
            $tree=Invoke-SampleGit @('-C',$receiver,'rev-parse','HEAD^{tree}')
            if ($commits -ne '3' -or $tree -cne (Invoke-SampleGit @('rev-parse','HEAD^{tree}'))) {throw 'Native git am did not restore the complete series tree.'}
            if ($report.IndexBefore -cne (Invoke-SampleGit @('ls-files','--stage','-z')) -or
                $report.FileBefore -cne (Get-FileHash -LiteralPath (Join-Path $repo '通道 [1].txt')).Hash) {throw 'Export touched source data.'}
            $report.Checks['isolated git am reconstructed the exact committed tree']=$true
            $report.Checks['source index and uncommitted file stayed unchanged']=$true
            $report.MailBytes=$bytes.Length
            $report.MailSHA256=(Get-FileHash -LiteralPath $series).Hash
        }
        'DiffScroll' {
            . (Join-Path $PSScriptRoot 'diff-scroll-smoke.ps1')
        }
        'DiffSelection' {
            Wait-DiffEvent 'diff-layout rows='
            # The popup occludes the entire reader, but its toolbar buttons
            # are still reported underneath. Distinguish the two surfaces.
            $menuItems=@('diff-copy-text','diff-copy-patch','diff-full-lines','diff-select-change','file-history','file-blame')
            $otherViews=@('patch-close','patch-lines','patch-clipboard','history-patch-0','history-patch-1','file-stage','file-discard')
            $readerBlocked=$menuItems+$otherViews
            $openTextMenu={
                param([string]$Row,[int]$Offset)
                Invoke-PaintedDiffStep $Row -With 'diff-wrap','diff-map' -Without $readerBlocked -ObserveOnly
                $before=Read-ProbeFile $timing
                if (!$before) {throw "Missing event baseline before opening the text menu on $Row"}
                Show-SourceMenu $Row $Offset
                Wait-DiffCheck "fresh text menu on $Row at $Offset" {
                    $log=Read-ProbeFile $timing
                    $log.StartsWith($before,[StringComparison]::Ordinal) -and
                        $log.Substring($before.Length) -match '(?m)\tdiff-menu\r?$'
                }
            }
            # The first two edits share an @@ header. The third has its own.
            Invoke-DiffButton 'diff-first-change'
            Wait-DiffEvent 'diff-change 1/3 source=8'
            Invoke-DiffButton '↓ 下一块'
            Wait-DiffEvent 'diff-change 2/3 source=17'
            Invoke-DiffButton 'diff-last-change'
            Wait-DiffEvent 'diff-change 3/3 source='
            Invoke-DiffButton '↓ 下一块'
            Wait-DiffEvent 'diff-change 3/3 source=' 2
            Invoke-DiffButton '↑ 上一块'
            Wait-DiffEvent 'diff-change 2/3 source=17' 2
            Invoke-DiffButton 'diff-first-change'
            Wait-DiffEvent 'diff-change 1/3 source=8' 2
            Invoke-SourceDrag 'diff-cell-26' 'diff-cell-29' 105 164
            Wait-DiffEvent 'diff-drag mode=Text side=Right source=10\.[1-9]\d*\.\.11\.[1-9]\d* writable=false'
            Save-ImageFrame 'drag-right'
            Test-SourceHighlight 'drag-right' 2
            & $openTextMenu 'diff-cell-26' 140
            Wait-DiffCheck 'partial text offers no patch' {
                $v=Get-DiffLayout
                $v.Contains('diff-full-lines') -and !$v.Contains('diff-copy-patch') -and $v.Contains('file-history')
            }
            Invoke-PaintedDiffStep 'diff-full-lines' -With 'diff-copy-text','file-history' -Without ($otherViews+'diff-copy-patch') -After 'diff-menu-selection'
            Wait-DiffEvent 'diff-menu-selection'
            Invoke-PaintedDiffStep 'diff-selection-menu' -With 'diff-wrap','diff-cell-26','diff-cell-29' -Without $readerBlocked -After 'diff-menu'
            Wait-DiffCheck 'complete rows reveal safe actions' {
                $v=Get-DiffLayout
                $v.Contains('diff-copy-patch') -and !$v.Contains('diff-full-lines') -and
                    $v.Contains('diff-copy-text') -and $v.Contains('file-history') -and !$v.Contains('patch-close')
            }
            Save-ImageFrame 'text-menu'
            Invoke-PaintedDiffStep 'diff-copy-patch' -With 'diff-copy-text','file-history' -Without ($otherViews+'diff-full-lines') -After 'patch-dialog','patch-exported'
            Wait-DiffEvent 'patch-exported'
            Wait-DiffCheck 'selected patch checked before copying' {
                $v=Get-DiffLayout
                $v.Contains('patch-close') -and !$v.Contains('diff-copy-text') -and !$v.Contains('diff-copy-patch') -and
                $v.Contains('patch-lines') -and $v.Contains('patch-clipboard') -and (!$ReadOnly -or (
                    !$v.Contains('patch-apply') -and !$v.Contains('patch-restore') -and
                    !$v.Contains('patch-path') -and !$v.Contains('patch-submit')
                ))
            }
            Save-ImageFrame 'reader-patch'
            Invoke-PaintedDiffStep 'patch-close' -With 'patch-lines','patch-clipboard' -Without $menuItems
            Wait-DiffCheck 'export closed' { !(Get-DiffLayout).Contains('patch-close') }
            Invoke-PaintedDiffStep 'diff-cell-28' -With 'diff-cell-25','diff-wrap','diff-map' -Without $readerBlocked -ObserveOnly
            # Demand correct pixels on the first read, even when mouse-up
            # immediately follows the final move, before GPUI can draw it.
            Invoke-SourceDrag 'diff-cell-28' 'diff-cell-25' 22 22 -ReleaseOnMove:$CaptureImages
            Wait-DiffEvent 'diff-drag mode=Lines side=Left source=8\.0\.\.9\.\d+ writable=false'
            Save-ImageFrame 'drag-left'
            Test-SourceHighlight 'drag-left' 1
            & $openTextMenu 'diff-cell-25' 126
            Invoke-PaintedDiffStep 'file-history' -With 'diff-copy-text','file-blame' -Without $otherViews -After 'inspect-ready rows=2 blame=false'
            Wait-DiffEvent 'inspect-ready rows=2 blame=false'
            $inspector=@{Position=''}
            Wait-DiffCheck 'two history entries and return button painted after the context menu closed' {
                $frame=Get-DiffLayout
                if (!$frame.Contains('history-patch-0') -or !$frame.Contains('history-patch-1') -or
                    !$frame.Contains('文件历史') -or $frame.Contains('file-history') -or $frame.Contains('diff-cell-26')) {
                    $inspector.Position=''
                    return $false
                }
                $position=($frame['文件历史']+$frame['history-patch-0']+$frame['history-patch-1']) -join ','
                $stable=$inspector.Position -ceq $position
                $inspector.Position=$position
                return $stable
            }
            Invoke-PaintedDiffStep '文件历史' -With 'history-patch-0','history-patch-1' -Without ($menuItems+@('patch-close','diff-cell-26'))
            Wait-DiffCheck 'return from native file history' {
                $frame=Get-DiffLayout
                $frame.Contains('diff-cell-26') -and !$frame.Contains('history-patch-0') -and !$frame.Contains('history-patch-1')
            }
            & $openTextMenu 'diff-cell-26' 106
            Invoke-PaintedDiffStep 'diff-select-change' -With 'diff-copy-text','file-history' -Without $otherViews -After 'diff-menu-selection'
            Wait-DiffEvent 'diff-menu-selection' 2
            Invoke-PaintedDiffStep 'diff-wrap' -With 'diff-selection-menu','diff-cell-26' -Without $readerBlocked
            Wait-DiffEvent 'unified=false wrap=true'
            Invoke-PaintedDiffStep 'diff-last-change' -With 'diff-wrap','diff-map' -Without $readerBlocked -After 'diff-change 3/3 source=26'
            Wait-DiffEvent 'diff-change 3/3 source=26' 3
            Wait-DiffCheck 'wrapped padding does not displace last change' { (Get-LastPatchRange)[0] -gt 5 }
            Invoke-PaintedDiffStep '单栏' -With 'diff-wrap','diff-map' -Without $readerBlocked
            Wait-DiffEvent 'unified=true wrap=true'
            Invoke-PaintedDiffStep 'diff-first-change' -With 'diff-wrap','diff-map' -Without $readerBlocked -After 'diff-change 1/3 source=8'
            Wait-DiffEvent 'diff-change 1/3 source=8' 3
            Wait-DiffCheck 'unified first change visible after returning' { (Get-LastPatchRange)[0] -le 2 }
            Invoke-PaintedDiffStep 'diff-wrap' -With 'diff-map','diff-first-change' -Without $readerBlocked
            Wait-DiffEvent 'unified=true wrap=false'
            Invoke-PaintedDiffStep '双栏' -With 'diff-wrap','diff-map' -Without $readerBlocked
            Wait-DiffEvent 'unified=false wrap=false' 2
            Invoke-PaintedDiffStep 'diff-first-change' -With 'diff-cell-26','↓ 下一块','↑ 上一块' -Without $readerBlocked -ObserveOnly
            Wait-DiffCheck 'navigation buttons in the same split frame' {
                $buttons=Get-DiffLayout
                $buttons.Contains('diff-cell-26') -and $buttons.Contains('diff-first-change') -and
                    $buttons.Contains('↓ 下一块') -and $buttons.Contains('↑ 上一块')
            }
            $buttons=Get-DiffLayout
            $at=(Read-ProbeFile $timing).Length
            foreach ($id in 'diff-first-change','↓ 下一块','↓ 下一块','↓ 下一块','↑ 上一块','diff-first-change') {
                $box=$buttons[$id]
                $probe.Click($box[0],$box[1],$false)
                $report.Controls.Add("rapid $id")
            }
            Wait-DiffCheck 'rapid navigation follows the last requested edit before paint' {
                $log=Read-ProbeFile $timing
                if ($log.Length -lt $at){return $false}
                $observed=@([regex]::Matches($log.Substring($at),'	diff-change (\d+)/3 source=(\d+)')|ForEach-Object {
                    $_.Groups[1].Value+'/'+$_.Groups[2].Value
                })
                if ($observed.Count -lt 6) {return $false}
                $report.RapidChanges=$observed
                if (($observed -join ' ') -cne '1/8 2/17 3/26 3/26 2/17 1/8'){throw "Wrong rapid edit sequence $observed"}
                return $true
            }
            Invoke-PaintedDiffStep 'file-1' -With 'diff-wrap','diff-map' -Without $readerBlocked -After 'change-selection count=1','diff-ready'
            Wait-DiffCheck 'old selection cannot follow another file' {
                $v=Get-DiffLayout
                !$v.Contains('diff-cell-26') -and !$v.Contains('diff-selection-menu') -and !$v.Contains('diff-copy-text') -and $v.Contains('diff-wrap')
            }
            Invoke-PaintedDiffStep 'local' -With 'diff-wrap','diff-map' -Without $readerBlocked -After 'local-open','diff-ready'
            Wait-DiffEvent 'local-open'
            Wait-DiffCheck 'working file projection' {
                $v=Get-DiffLayout
                $v.Contains('diff-cell-26') -and ($ReadOnly -or $v.Contains('暂存文件'))
            }
            Invoke-PaintedDiffStep 'diff-cell-26' -With 'diff-cell-29','diff-wrap','diff-map' -Without $readerBlocked -ObserveOnly
            Invoke-SourceDrag 'diff-cell-26' 'diff-cell-29' 109 160
            Wait-DiffEvent 'diff-drag mode=Text side=Right .*writable=false' 2
            Wait-DiffCheck 'text drag cannot stage hidden or partial content' {
                $v=Get-DiffLayout
                !$v.Contains('暂存选区') -and !$v.Contains('暂存此块') -and (!$ReadOnly -or !$v.Contains('暂存文件'))
            }
            Invoke-SourceDrag 'diff-cell-26' 'diff-cell-28' 107 146
            Wait-DiffCheck 'crossing panes cannot leave the initial mouse-down row writable' {
                $v=Get-DiffLayout
                !$v.Contains('暂存选区') -and !$v.Contains('暂存此块')
            }
            if ((Invoke-SampleGit @('rev-parse',':a-选择.rs')) -ne $report.IndexBefore -or
                (Get-FileHash -LiteralPath (Join-Path $repo 'a-选择.rs')).Hash -ne $report.WorkBefore) {
                throw 'Selection test changed the index or working file.'
            }
            $report.Checks['index and working bytes unchanged']=$true
            if ($ReadOnly) {
                if ((Test-Path "$data/session.json") -or (Test-Path "$data/recovery")) {throw 'Read-only preview wrote session or recovery data.'}
                $report.Checks['no shared session or recovery writes']=$true
            }
        }
        'MixedText' {
            Wait-DiffEvent 'diff-layout rows='
            Wait-DiffCheck 'foldable context' { @((Get-DiffLayout).Keys -match '^diff-fold-\d+$').Count -gt 0 }
            $fold=@{}
            $report.MixedFold=$fold
            Wait-MixedReader $fold 'InlineOn'
            Save-ImageFrame 'inline-on'
            if ($CaptureImages) {
                Invoke-DiffButton 'diff-settings'
                Invoke-DiffButton 'diff-inline'
                Wait-DiffEvent 'inline=false'
                Invoke-DiffButton 'diff-settings'
                Wait-MixedReader $fold 'InlineOff'
                Save-ImageFrame 'inline-off'
                Invoke-DiffButton 'diff-settings'
                Invoke-DiffButton 'diff-inline'
                Wait-DiffEvent 'inline=true'
                Invoke-DiffButton 'diff-settings'
            }
            Wait-MixedReader $fold 'BeforeClick'
            $probe.Click($fold.BeforeClick[0],$fold.BeforeClick[1],$false)
            $report.Controls.Add($fold.Control)
            Wait-DiffEvent 'diff-folded groups=1 '
            $probe.Key(0x72)
            Wait-DiffEvent 'diff-find-open'
            Send-DiffFieldText Find 'ADC'
            Wait-DiffEvent 'hits=12 '
            $wide=(Get-DiffLayout)['diff-find-input']
            Resize-DiffWindow 980 760
            Wait-DiffCheck 'narrow search tools and editable text visible' {
                $v=Get-DiffLayout
                $v.Contains('diff-find-input') -and $v['diff-find-input'][2] -ge 80 -and
                    $v['diff-find-input'][2] -lt $wide[2] -and
                    @('Aa','整词','仅改动','仅匹配行','↑','↓','leave-diff-input' | Where-Object {
                        !$v.Contains($_) -or $v[$_][2] -lt 11
                    }).Count -eq 0
            }
            Invoke-DiffButton '整词'
            Wait-DiffEvent 'hits=6 '
            Invoke-DiffButton 'Aa'
            Wait-DiffEvent 'hits=4 '
            Invoke-DiffButton '仅改动'
            Wait-DiffEvent 'hits=3 '
            Invoke-DiffButton '仅匹配行'
            Wait-DiffEvent 'rows=1 hits=3 .*unified=false wrap=false filter=true'
            $probe.Key(0x72)
            Wait-DiffEvent 'diff-match 2'
            $probe.Key(0x72)
            Wait-DiffEvent 'diff-match 3'
            $probe.Key(0x72)
            Wait-DiffEvent 'diff-match 1'
            Save-ImageFrame 'narrow-search'
            # Backspace uses the window queue, WM_CHAR uses a synchronous
            # send. Require the cleared query before entering another word.
            $clearPattern='\tdiff-layout rows=[1-9][0-9]* hits=0 .*filter=false'
            $clears=[regex]::Matches((Read-ProbeFile $timing),$clearPattern).Count
            foreach ($unused in 1..3) { $probe.Key(0x08) }
            Wait-DiffEvent $clearPattern ($clears+1)
            Send-DiffFieldText Find '终点'
            Wait-DiffEvent 'rows=1 hits=1 .*filter=true'
            Save-ImageFrame 'horizontal-tail'
            Invoke-DiffButton '仅匹配行'
            Wait-DiffEvent 'hits=1 .*filter=false'
            Invoke-DiffButton 'leave-diff-input'
            Wait-DiffEvent 'diff-panel-closed'
            Invoke-DiffButton 'diff-wrap'
            Wait-DiffEvent 'unified=false wrap=true'
            Wait-DiffCheck 'long right-pane line anchored to the matching fragment' {
                (Get-LastPatchRange)[0] -gt 300
            }
            Invoke-DiffButton '单栏'
            Wait-DiffEvent 'unified=true wrap=true'
            $probe.Key(0x72)
            Wait-DiffEvent 'diff-find-open' 2
            Wait-DiffEvent 'hits=1 .*unified=true wrap=true filter=false'
            Wait-DiffCheck 'unified view stays near the final Chinese word' {
                (Get-LastPatchRange)[0] -gt 200
            }
            Save-ImageFrame 'wrapped-tail'
            Test-TextFrames
            $probe.Key(0x1b)
            Wait-DiffEvent 'diff-panel-closed' 2
            Test-TextDrag
        }
        'LongLine' {
            Wait-DiffEvent 'diff-layout rows=18 '
            $probe.Key(0x72)
            Wait-DiffEvent 'diff-find-open'
            Send-DiffFieldText Find 'end_marker'
            Wait-DiffEvent 'hits=1 '
            Invoke-DiffButton 'Aa'
            Wait-DiffEvent 'diff-layout rows=18 hits=0 ' 2
            Invoke-DiffButton 'Aa'
            Wait-DiffEvent 'hits=1 ' 2
            Invoke-DiffButton 'leave-diff-input'
            Wait-DiffEvent 'diff-panel-closed'
            Invoke-DiffButton 'diff-wrap'
            Wait-DiffEvent 'wrap=true'
            Wait-DiffCheck 'end of long line visible' { (Get-LastPatchRange)[0] -gt 32 }
            $report.WrappedRange = Get-LastPatchRange
            Invoke-DiffButton '↓ 下一块'
            Invoke-DiffButton '↑ 上一块'
            Wait-DiffCheck 'first hunk visible' { (Get-LastPatchRange)[0] -eq 0 }
        }
        'ImageCross' {
            . (Join-Path $PSScriptRoot 'image-cross-smoke.ps1')
        }
        'Image' {
            Wait-DiffEvent 'media-ready'
            Wait-DiffEvent 'media-pixels plane=2x2 bytes=48 changed=2 total=4'
            foreach ($mode in @(@('旧版','Old'),@('新版','New'),@('叠加','Overlay'),@('像素差异','Difference'),@('并排','Both'))) {
                Invoke-DiffButton $mode[0]
                Wait-DiffEvent "media-view $($mode[1])"
                if ($mode[1] -eq 'Overlay') {
                    Invoke-DiffButton 'opacity-25'
                    Wait-DiffEvent 'media-alpha 25'
                }
            }
            Invoke-DiffButton 'media-native'
            Wait-DiffEvent 'media-native'
            Invoke-DiffButton 'media-in'
            Wait-DiffEvent 'media-zoom 125%'
            Invoke-DiffButton 'media-out'
            Wait-DiffEvent 'media-zoom 100%'
            Invoke-DiffButton 'media-fit'
            Wait-DiffEvent 'media-fit'
            Invoke-DiffButton 'media-bg'
            Wait-DiffEvent 'media-dark false'
            Test-ImageDrag 'media-canvas-1' 64 16
        }
        'ImageLfs' {
            Wait-DiffEvent 'media-pixels plane=400x200 bytes=832000 changed=44801 total=76800 added=12800 removed=12800 alpha=1 lfs-verified=true lfs-verified=true'
            Wait-DiffCheck 'pointer and object identities' {
                $v=Get-DiffLayout
                $v.Contains('lfs-oid-0') -and $v.Contains('lfs-oid-1') -and $v.Contains('blob-oid-0') -and $v.Contains('blob-oid-1')
            }
            Save-ImageFrame 'pair'
            Invoke-DiffButton '叠加'
            Wait-DiffEvent 'media-view Overlay'
            Invoke-DiffButton 'opacity-75'
            Wait-DiffEvent 'media-alpha 75'
            Save-ImageFrame 'overlay'
            Invoke-DiffButton '分割'
            Wait-DiffEvent 'media-view Split'
            Test-ImageDrag 'media-divider' 70
            Wait-DiffEvent 'media-divider ratio=0\.[5-9]'
            Wait-DiffCheck 'split line moved without shifting viewport' {
                $v=Get-DiffLayout
                $v.Contains('media-divider') -and $v.Contains('media-canvas-2') -and
                    [Math]::Abs($v['media-divider'][0]-$v['media-canvas-2'][0]-70) -le 2
            }
            Test-ImageDrag 'media-divider' -140
            Wait-DiffCheck 'split line can reveal the changed region again' {
                $v=Get-DiffLayout
                $v.Contains('media-divider') -and $v.Contains('media-canvas-2') -and
                    [Math]::Abs($v['media-divider'][0]-$v['media-canvas-2'][0]+70) -le 2
            }
            $center=(Get-DiffLayout)['media-canvas-2']
            Save-ImageFrame 'split'
            $null=$probe.WheelAt($center[0],$center[1],1)
            Wait-DiffEvent 'media-wheel zoom='
            Invoke-DiffButton '像素差异'
            Wait-DiffEvent 'media-view Difference'
            Invoke-DiffButton 'media-native'
            Wait-DiffEvent 'media-native'
            Save-ImageFrame 'native-map'
            Test-NativeMap
            Test-ImageDrag 'media-canvas-2' 40 1
            Invoke-DiffButton 'side-group-0'
            Invoke-DiffButton 'wt-1' -Double
            Wait-DiffEvent 'media-released bytes=832000'
            Wait-DiffEvent 'media-pixels plane=400x200' 2
            Wait-DiffCheck 'linked worktree opens both verified objects' {
                $v=Get-DiffLayout
                $v.Contains('tab-1') -and $v.Contains('media-canvas-1') -and $v.Contains('分割')
            }
            Invoke-DiffButton 'tab-0'
            Wait-DiffEvent 'media-released bytes=832000' 2
            Wait-DiffEvent 'media-pixels plane=400x200' 3
            Wait-DiffCheck 'returning restores the combined mode' { (Get-DiffLayout).Contains('media-canvas-2') }
            Invoke-DiffButton 'remove-1'
            Wait-DiffCheck 'linked tab closes' { !(Get-DiffLayout).Contains('tab-1') }
            foreach ($fileIndex in 1,2) {
                Invoke-DiffButton "file-$fileIndex"
                Wait-DiffEvent 'media-pixels plane=0x0 bytes=0 lfs-verified=false lfs-verified=false' $fileIndex
                Wait-DiffCheck "blocked object $fileIndex stays a pointer" {
                    $v=Get-DiffLayout
                    $v.Contains('lfs-oid-0') -and $v.Contains('lfs-oid-1') -and !$v.Contains('分割') -and
                        !$v.Contains('media-native') -and !$v.Contains('像素差异')
                }
                Save-ImageFrame "blocked-$fileIndex"
            }
            Invoke-DiffButton 'file-0'
            Wait-DiffEvent 'media-pixels plane=400x200' 4
            if ((Test-Path -LiteralPath (Join-Path $repo 'filter-ran')) -or
                (Test-Path -LiteralPath (Join-Path $run 'linked/filter-ran')) -or
                (Invoke-SampleGit @('-C',(Join-Path $run 'linked'),'status','--porcelain=v1'))) {
                throw 'Unexpected filter execution or linked worktree changes.'
            }
            $report.Checks['no clean or smudge filter ran'] = $true
        }
        'ExternalMerge' {
            . (Join-Path $PSScriptRoot 'merge-tool-smoke.ps1')
        }
        'ConflictDraft' {
            . (Join-Path $PSScriptRoot 'conflict-draft-smoke.ps1')
        }
        'ConflictResult' {
            $file=Join-Path $repo 'conflict.txt'
            $original=(Get-FileHash -LiteralPath $file).Hash
            $unmerged=Invoke-SampleGit @('ls-files','--unmerged','-z')
            Invoke-ConflictStep 'sequence-banner' 'sequence-ready'
            Wait-DiffEvent 'sequence-ready'
            Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
            Wait-DiffEvent 'conflict-ready'
            if ($ReadOnly) {
                Wait-DiffCheck 'read-only conflict review has no editor or write controls' {
                    $v=Get-DiffLayout
                    $v.Contains('conflict-both') -and !$v.Contains('conflict-blocks') -and
                        !$v.Contains('resolve-ours') -and !$v.Contains('resolve-theirs') -and
                        !$v.Contains('resolve-mark') -and !$v.Contains('result-edit') -and !$v.Contains('block-review')
                }
                Save-ImageFrame 'result-readonly'
                Invoke-ConflictStep 'conflict-close' -With 'conflict-both'
                Invoke-ConflictStep 'conflict-inspect' -ObserveOnly
                if ((Get-FileHash -LiteralPath $file).Hash -ne $original -or
                    (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $unmerged -or
                    (Test-Path "$data/session.json") -or (Test-Path "$data/recovery")) {
                    throw 'Read-only conflict review changed the fixture or session.'
                }
                $report.Checks['read only preserves file, stages and shared settings']=$true
                break
            }
            Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
            Wait-DiffCheck 'pending region blocks full-result editing' {
                $v=Get-DiffLayout
                $v.Contains('block-ours') -and !$v.Contains('result-edit') -and !$v.Contains('block-preview')
            }
            Invoke-ConflictStep 'block-ours' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-preview' 'conflict-block-preview' -With 'block-back' -Without 'block-draft'
            Wait-DiffEvent 'conflict-block-preview'
            Invoke-ConflictStep 'result-edit' 'conflict-result-edit' -With 'block-review'
            Wait-DiffEvent 'conflict-result-edit'
            Wait-DiffCheck 'editing requires a new preview and protects the unsaved draft' {
                $v=Get-DiffLayout
                $v.Contains('result-field') -and !$v.Contains('block-review') -and
                    !$v.Contains('conflict-refresh') -and !$v.Contains('conflict-close')
            }
            Send-ConflictText Result '<<<<<<<<< invalid' -NewLine
            Invoke-ConflictStep 'result-preview' 'conflict-result-rejected' -With 'result-field'
            Wait-DiffEvent 'conflict-result-rejected'
            Save-ImageFrame 'result-rejected'
            Invoke-ConflictStep 'block-back' 'conflict-protect edit' -With 'result-field'
            Wait-DiffEvent 'conflict-protect edit'
            Invoke-ConflictStep 'conflict-keep' 'conflict-keep'
            Invoke-ConflictStep 'block-back' 'conflict-protect edit' -With 'result-field'
            Invoke-ConflictStep 'conflict-discard' 'conflict-accept edit','conflict-edit-cancel'
            Wait-DiffEvent 'conflict-edit-cancel'
            Invoke-ConflictStep 'result-edit' 'conflict-result-edit' -With 'block-review'
            Send-ConflictText Result 'discard this draft' -NewLine
            Invoke-ConflictStep 'result-preview' 'conflict-result-preview' -With 'result-field'
            Wait-DiffEvent 'conflict-result-preview'
            Invoke-ConflictStep 'block-back' 'conflict-protect result' -With 'result-edit','block-review'
            Wait-DiffEvent 'conflict-protect result'
            Invoke-ConflictStep 'conflict-discard' 'conflict-accept result','conflict-result-restored'
            Wait-DiffEvent 'conflict-result-restored'
            Invoke-ConflictStep 'result-edit' 'conflict-result-edit' -With 'block-review'
            Send-ConflictText Result '第一行手工结果' -NewLine
            Send-ConflictText Result '第二行结果' -NewLine
            # Let GPUI present the final WM_CHAR batch before reading the editor.
            if ($CaptureImages) { [Threading.Thread]::Sleep(240) }
            Save-ImageFrame 'result-editor'
            Invoke-ConflictStep 'result-preview' 'conflict-result-preview' -With 'result-field'
            Wait-DiffEvent 'conflict-result-preview' 2
            Save-ImageFrame 'result-approved'
            Invoke-ConflictStep 'block-review' 'plan-ready' -With 'result-edit' -Without 'result-field'
            Wait-DiffCheck 'edited result plan ready' { (Get-DiffLayout).Contains('plan-confirm') }
            if ((Get-FileHash -LiteralPath $file).Hash -ne $original -or
                (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $unmerged) {throw 'Editing or preview wrote repository data.'}
            $report.Checks['original worktree and stages retained until confirmation']=$true
            Save-ImageFrame 'result-confirm'
            Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-ok','sequence-ready' -With 'plan-cancel','block-review' -Without 'plan-retry'
            Wait-DiffEvent 'write-ok'
            $text=@('头部','本地','尾行','第一行手工结果','第二行结果') -join [Environment]::NewLine
            $expected=[byte[]]([Text.Encoding]::UTF8.GetPreamble()+[Text.Encoding]::UTF8.GetBytes($text))
            $disk=[IO.File]::ReadAllBytes($file)
            if ([Convert]::ToHexString($disk) -cne [Convert]::ToHexString($expected)) {throw 'BOM, CRLF or explicit final line changed.'}
            $oid=Invoke-SampleGit @('hash-object','--no-filters','--','conflict.txt')
            if (!$oid -or (Invoke-SampleGit @('rev-parse',':conflict.txt')) -cne $oid -or
                (Invoke-SampleGit @('ls-files','--unmerged','-z'))) {throw 'Unexpected staged conflict result.'}
            $report.Checks['exact UTF-8 BOM and CRLF with no final newline on disk and in index']=$true
            Invoke-ConflictStep 'undo-resolution-0' 'plan-ready'
            Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-ok','sequence-ready' -With 'plan-cancel','undo-resolution-0' -Without 'plan-retry'
            Wait-DiffEvent 'write-ok' 2
            if ((Get-FileHash -LiteralPath $file).Hash -ne $original -or
                (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $unmerged) {throw 'Undo failed to restore the original stages or file.'}
            $report.Checks['undo restored all conflict entries and worktree bytes']=$true
            Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
            Wait-DiffEvent 'conflict-ready' 2
            Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
            Invoke-ConflictStep 'block-theirs' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-preview' 'conflict-block-preview' -With 'block-back' -Without 'block-draft'
            Wait-DiffEvent 'conflict-block-preview' 2
            Invoke-ConflictStep 'result-edit' 'conflict-result-edit' -With 'block-review'
            Send-ConflictText Result ' hand edit'
            Invoke-ConflictStep 'result-preview' 'conflict-result-preview' -With 'result-field'
            Wait-DiffEvent 'conflict-result-preview' 3
            Invoke-ConflictStep 'block-review' 'plan-ready' -With 'result-edit' -Without 'result-field'
            Wait-DiffCheck 'second plan ready for external edit test' { (Get-DiffLayout).Contains('plan-confirm') }
            [IO.File]::WriteAllText($file,'external editor wins')
            Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-error' -With 'plan-cancel','block-review' -Without 'plan-retry'
            Wait-DiffEvent 'write-error'
            if ([IO.File]::ReadAllText($file) -cne 'external editor wins' -or
                (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $unmerged) {throw 'Stale result overwrote a third-party edit.'}
            $report.Checks['stale full-result preview rejected without replacing external edit']=$true
            Invoke-ConflictStep 'plan-retry' -With 'plan-cancel','block-review' -Without 'plan-confirm' -ObserveOnly
            if (!$probe.RequestClose()) { throw 'Window close request failed.' }
            Wait-DiffEvent 'conflict-protect window'
            Invoke-ConflictStep 'conflict-keep' 'conflict-keep'
            Invoke-ConflictStep 'block-back' 'conflict-protect result' -With 'result-edit','block-review'
            Invoke-ConflictStep 'conflict-discard' 'conflict-accept result','conflict-result-restored'
            Invoke-ConflictStep 'conflict-close' 'conflict-protect close' -With 'block-review','result-edit'
            Invoke-ConflictStep 'conflict-discard' 'conflict-accept close'
            Wait-DiffEvent 'conflict-accept close'
            Invoke-ConflictStep 'conflict-inspect' -ObserveOnly
        }
        'Blocks' {
            $file = Join-Path $repo 'conflict.txt'
            $original = [IO.File]::ReadAllText($file)
            $stages = Invoke-SampleGit @('ls-files','--unmerged','-z')
            Invoke-ConflictStep 'sequence-banner' 'sequence-ready'
            Wait-DiffEvent 'sequence-ready'
            Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
            Wait-DiffEvent 'conflict-ready'
            Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
            Invoke-ConflictStep 'block-base' -With 'block-ours'
            Invoke-ConflictStep 'block-ours' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-next' -With 'block-edit'
            Invoke-ConflictStep 'block-theirs-first' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-pending' -With 'block-draft'
            Invoke-ConflictStep 'block-edit' 'conflict-edit-open' -With 'block-ours'
            Wait-DiffEvent 'conflict-edit-open'
            Send-ConflictText Block '人工合并'
            Invoke-ConflictStep 'block-save-edit' 'conflict-block-chosen' -With 'block-field'
            Wait-DiffEvent 'conflict-block-chosen' 3
            Invoke-ConflictStep 'block-preview' 'conflict-block-preview' -With 'block-back' -Without 'block-draft'
            Wait-DiffEvent 'conflict-block-preview'
            Invoke-ConflictStep 'block-review' 'plan-ready' -With 'result-edit' -Without 'result-field'
            Wait-DiffCheck 'block plan ready' { (Get-DiffLayout).Contains('plan-confirm') }
            if ((Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $stages -or
                [IO.File]::ReadAllText($file) -cne $original) { throw 'A block preview performed a write.' }
            Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-ok','sequence-ready' -With 'plan-cancel','block-review' -Without 'plan-retry'
            Wait-DiffEvent 'write-ok'
            $wanted = Get-ConflictContent @('mine1') @('in2','mine2') @('人工合并')
            if ([Convert]::ToHexString([IO.File]::ReadAllBytes($file)) -cne
                [Convert]::ToHexString([Text.Encoding]::UTF8.GetBytes($wanted))) {
                throw 'Unexpected multi-block worktree bytes.'
            }
            # Compare the exact object identity, independent of the console's
            # output encoding, including the final newline and every CR byte.
            $rawOid = Invoke-SampleGit @('hash-object','--no-filters','--','conflict.txt')
            if (!$rawOid -or (Invoke-SampleGit @('rev-parse',':conflict.txt')) -cne $rawOid) {throw 'Index and worktree bytes differ'}
            if (Invoke-SampleGit @('ls-files','--unmerged','-z')) {throw 'Still has unmerged entries'}
            $report.Checks['three choices staged exactly'] = $true
            Invoke-ConflictStep 'undo-resolution-0' 'plan-ready'
            Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-ok','sequence-ready' -With 'plan-cancel','undo-resolution-0' -Without 'plan-retry'
            Wait-DiffEvent 'write-ok' 2
            if ([IO.File]::ReadAllText($file) -cne $original -or
                (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $stages) { throw 'Undo did not restore exact conflict stages.' }
            $report.Checks['exact stage undo'] = $true
            Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
            Wait-DiffEvent 'conflict-ready' 2
            Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
            Invoke-ConflictStep 'block-theirs' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-next' -With 'block-edit'
            Invoke-ConflictStep 'block-ours-first' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-next' -With 'block-edit'
            Invoke-ConflictStep 'block-ours' 'conflict-block-chosen' -With 'block-edit'
            Invoke-ConflictStep 'block-preview' 'conflict-block-preview' -With 'block-back' -Without 'block-draft'
            Wait-DiffEvent 'conflict-block-preview' 2
            Invoke-ConflictStep 'block-review' 'plan-ready' -With 'result-edit' -Without 'result-field'
            Wait-DiffCheck 'stale plan visible' { (Get-DiffLayout).Contains('plan-confirm') }
            [IO.File]::WriteAllText($file,'external edit'+[char]10)
            Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-error' -With 'plan-cancel','block-review' -Without 'plan-retry'
            Wait-DiffEvent 'write-error'
            if ([IO.File]::ReadAllText($file) -cne ('external edit'+[char]10) -or
                (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $stages) { throw 'Stale plan overwrote an external edit.' }
            $report.Checks['external edit preserved'] = $true
            Invoke-ConflictStep 'plan-cancel' -With 'plan-retry','block-review' -Without 'plan-confirm'
            Invoke-ConflictStep 'conflict-close' 'conflict-protect close' -With 'block-review','result-edit'
            Wait-DiffEvent 'conflict-protect close'
            Invoke-ConflictStep 'conflict-discard' 'conflict-accept close'
            Wait-DiffEvent 'conflict-accept close'
            Invoke-ConflictStep 'conflict-inspect' -ObserveOnly
        }
        'Files' {
            Wait-DiffCheck 'initial expanded compact folder' { (Get-DiffLayout).Contains('change-dir-0') }
            Invoke-DiffButton 'change-dir-0'
            Wait-DiffEvent 'change-selection count=3'
            Invoke-DiffButton 'change-fold-0'
            Wait-DiffCheck 'folded folder hides children' { !(Get-DiffLayout).Contains('file-0') }
            Invoke-DiffButton 'change-fold-all'
            Wait-DiffCheck 'expanded folder shows children' { (Get-DiffLayout).Contains('file-0') }
            Invoke-DiffButton 'change-filter'
            Send-DiffFieldText Files 'rtl'
            Wait-DiffEvent 'change-filter matches=2'
            # A filter event precedes the painted list. The folder keeps its
            # layout ID across projections, but a click on the old projection
            # must be ignored. Wait for the two actual leaves in stable rows.
            $filtered=@{Last=''}
            Wait-DiffCheck 'rtl filter painted both files below the folder' {
                $last=$filtered.Last
                $filtered.Last=''
                $v=Get-DiffLayout
                if (!$v.Contains('change-clear') -or !$v.Contains('change-dir-0') -or
                    !$v.Contains('file-0') -or !$v.Contains('file-1') -or
                    @($v.Keys -cmatch '^file-\d+$').Count -ne 2) {return $false}
                $row=$v['change-dir-0']
                if ($row[2] -lt 10 -or $row[3] -lt 10 -or
                    $v['file-0'][1] -le $row[1] -or $v['file-1'][1] -le $row[1]) {return $false}
                $filtered.Last=($row+$v['file-0']+$v['file-1']) -join ','
                $filtered.Last -ceq $last
            }
            Invoke-DiffButton 'change-dir-0'
            Wait-DiffEvent 'change-selection count=2'
            Invoke-DiffButton 'change-view'
            Wait-DiffCheck 'flat view only contains hits' {
                $ids = Get-DiffLayout
                $ids.Contains('file-0') -and $ids.Contains('file-1') -and !$ids.Contains('change-dir-0') -and !$ids.Contains('file-2')
            }
            Invoke-DiffButton 'file-0'
            Wait-DiffEvent 'change-selection count=1'
            $probe.Key(0x28) # Down
            Wait-DiffEvent 'change-selection count=1' 2
            Invoke-DiffButton 'change-clear'
            Invoke-DiffButton 'change-view'
            Invoke-DiffButton 'local'
            Wait-DiffEvent 'local-open'
            Wait-DiffCheck 'local changes displayed' {
                $ids = Get-DiffLayout
                $ids.Contains('change-dir-0') -and $ids.Contains('file-0') -and $ids.Contains('file-1') -and !$ids.Contains('file-2')
            }
        }
        'Inspect' {
            Invoke-DiffButton '文件历史'
            Wait-DiffEvent 'inspect-ready rows=4 blame=false'
            Invoke-DiffButton 'inspect-find'
            Send-DiffFieldText Inspect 'z-initial'
            Wait-DiffEvent 'inspect-filter matches=2'
            Wait-DiffCheck 'two filtered history records have actually been painted' {
                $visible=Get-DiffLayout
                $visible.Contains('history-patch-0') -and $visible.Contains('history-patch-1') -and
                    !$visible.Contains('history-patch-2') -and !$visible.Contains('history-patch-3')
            }
            Invoke-DiffButton 'history-patch-1'
            Wait-DiffEvent 'patch-dialog'
            Invoke-DiffButton 'patch-submit'
            Wait-DiffEvent 'patch-exported'
            $export = Join-Path $run 'before-rename.patch'
            Save-TestExport $export 1
            $patchText = [IO.File]::ReadAllText($export)
            if (!$patchText.Contains('b/z-initial.rs') -or $patchText.Contains('a-unrelated')) { throw 'History used the wrong source path.' }
            # The saved-path message reflows the close button. The history
            # filter remains painted but covered until this overlay is gone.
            Invoke-PaintedDiffStep 'patch-close' -With 'patch-path','patch-clipboard','patch-submit'
            Invoke-PaintedDiffStep 'inspect-clear' -With 'inspect-query' -Without 'patch-close','patch-submit','patch-path' -After 'inspect-cleared'
            Invoke-PaintedDiffStep '追溯' -With 'inspect-find' -Without 'patch-close','inspect-query'
            Wait-DiffEvent 'inspect-ready rows=3 blame=true'
            # Both history and blame use entry-N. Do not click the prior
            # document while the first blame rows are waiting for paint.
            Invoke-PaintedDiffStep 'entry-0' -With 'entry-1','entry-2','inspect-pin','inspect-encoding' -Without 'history-patch-0','inspect-query' -After 'inspect-line'
            Wait-DiffEvent 'inspect-line'
            Invoke-PaintedDiffStep 'inspect-pin' -With 'inspect-origin','inspect-encoding' -After 'inspect-filter matches=2'
            Wait-DiffEvent 'inspect-filter matches=2' 2
            Invoke-PaintedDiffStep 'inspect-clear' -With 'entry-0','entry-1','inspect-pin' -Without 'entry-2' -After 'inspect-cleared'
            Invoke-PaintedDiffStep 'inspect-origin' -With 'entry-0','entry-1','entry-2','inspect-pin' -Without 'inspect-clear','history-patch-0' -After 'inspect-jump'
            Wait-DiffEvent 'inspect-jump'
            Wait-DiffEvent 'inspect-positioned'
            Wait-DiffCheck 'origin patch was painted before returning to file history' {
                $controls = Get-DiffLayout
                $controls.Contains('rail-patch') -and !$controls.Contains('rail-inspect')
            }
            Invoke-DiffButton '文件历史'
            Wait-DiffEvent 'inspect-ready rows=1 blame=false'
            Invoke-PaintedDiffStep 'local' -With 'history-patch-0' -Without 'entry-1' -After 'local-open','diff-ready'
            Wait-DiffEvent 'local-open'
            Invoke-PaintedDiffStep '追溯' -With 'pane-worktree','rail-patch' -Without 'rail-inspect'
            Wait-DiffEvent 'inspect-ready rows=3 blame=true' 2
            Invoke-DiffButton 'inspect-find'
            Send-DiffFieldText Inspect 'disk_only'
            Wait-DiffEvent 'inspect-filter matches=1'
            Wait-DiffCheck 'worktree line has no fake commit' {
                $v=Get-DiffLayout
                $v.Contains('entry-0') -and !$v.Contains('entry-1') -and $v.Contains('inspect-query') -and !$v.Contains('inspect-origin')
            }
            Invoke-PaintedDiffStep '已暂存' -With 'inspect-query','entry-0' -Without 'inspect-origin' -After 'diff-ready'
            Invoke-PaintedDiffStep '追溯' -With 'pane-index','rail-patch' -Without 'rail-inspect'
            Wait-DiffEvent 'inspect-ready rows=3 blame=true' 3
            Invoke-DiffButton 'inspect-find'
            Send-DiffFieldText Inspect 'disk_only'
            Wait-DiffEvent 'inspect-filter matches=0'
        }
        'Patch' {
            $file = Join-Path $repo 'preview.txt'
            $patch = Join-Path $run 'incoming.patch'
            $export = Join-Path $run 'history.patch'
            $payload = (@('--- a/preview.txt','+++ b/preview.txt','@@ -1 +1 @@','-new','+applied','') -join [char]10)
            [IO.File]::WriteAllText($patch,$payload)
            Invoke-DiffButton '文件历史'
            Invoke-DiffButton 'history-patch-0'
            Wait-DiffEvent 'patch-dialog'
            Invoke-DiffButton 'patch-submit'
            Wait-DiffEvent 'patch-exported'
            Save-TestExport $export 1
            if ([IO.File]::ReadAllText($export) -notmatch '-old\n\+new\n') { throw 'Wrong history patch bytes.' }
            Invoke-PaintedDiffStep 'patch-apply' -With 'patch-path','patch-clipboard','patch-submit'
            Send-DiffPatchPath $patch -Apply
            Invoke-PatchReview 'patch-checked' 'apply'
            Wait-DiffEvent 'patch-checked'
            [IO.File]::WriteAllText($patch,$payload.Replace('applied','external'))
            Invoke-PatchReview 'patch-failed' 'apply'
            Wait-DiffEvent 'patch-failed'
            if ([IO.File]::ReadAllText($file) -cne ('new'+[char]10)) { throw 'Replaced input changed the worktree.' }
            [IO.File]::WriteAllText($patch,$payload)

            $preview = 1
            $n = 0
            foreach ($target in 'worktree','index') {
                $n++
                if ($target -eq 'index') {
                    Invoke-PaintedDiffStep 'patch-apply' -With 'patch-submit','patch-path' -Without 'patch-clipboard','patch-confirm'
                    Invoke-PaintedDiffStep 'patch-index' -With 'patch-path','patch-worktree','patch-submit'
                    Send-DiffPatchPath $patch -Apply
                }
                Invoke-PatchReview 'patch-checked' 'apply'
                $preview++
                Wait-DiffEvent 'patch-checked' $preview
                if ((Invoke-SampleGit @('status','--porcelain=v1'))) { throw 'Preview changed the fixture.' }
                Invoke-PatchReview 'patch-applied' 'apply'
                Wait-DiffEvent 'patch-applied' $n
                $disk = [IO.File]::ReadAllText($file)
                $index = Invoke-SampleGit @('cat-file','blob',':preview.txt')
                if ($target -eq 'index') {
                    if ($disk -cne ('new'+[char]10) -or $index -cne 'applied') { throw 'Wrong index result.' }
                } elseif ($disk -cne ('applied'+[char]10) -or $index -cne 'new') { throw 'Wrong worktree result.' }
                $report.Checks["$target scope"] = $true
                Invoke-PatchReview 'patch-checked' 'restore'
                $preview++
                Wait-DiffEvent 'patch-checked' $preview
                if ([IO.File]::ReadAllText($file) -cne $disk -or
                    (Invoke-SampleGit @('cat-file','blob',':preview.txt')) -cne $index) { throw 'Undo preview changed the fixture.' }
                Invoke-PatchReview 'patch-restored' 'restore'
                Wait-DiffEvent 'patch-restored' $n
                if ((Invoke-SampleGit @('status','--porcelain=v1')) -or
                    [IO.File]::ReadAllText($file) -cne ('new'+[char]10)) { throw 'Recovery was not byte-exact.' }
                $report.Checks["$target recovery"] = $true
            }
            Invoke-PaintedDiffStep 'patch-close' -With 'patch-path','patch-submit' -Without 'patch-confirm','patch-clipboard'
            $hidden=@('patch-close','patch-submit','patch-confirm','patch-apply','patch-path')
            Invoke-PaintedDiffStep 'refresh' -Without $hidden -ObserveOnly
            [IO.File]::WriteAllText($file,'local change'+[char]10)
            Invoke-PaintedDiffStep 'refresh' -Without $hidden -After 'repository-open','history-complete'
            Invoke-PaintedDiffStep 'local' -Without $hidden
            Wait-DiffEvent 'local-open'
            Wait-DiffCheck 'local file choice' {
                $v=Get-DiffLayout
                $local=(Read-ProbeFile $timing) -split '\tlocal-open'
                $v.Contains('file-0') -and @($v.Keys -match '^diff-cell-\d+$').Count -gt 0 -and
                    $local.Count -gt 1 -and $local[-1] -match '\tdiff-ready'
            }
            Invoke-DiffButton 'patch-tools'
            Invoke-DiffButton 'patch-submit'
            Wait-DiffEvent 'patch-exported' 2
            $localPatch = Join-Path $run 'local.patch'
            Save-TestExport $localPatch 2
            if ([IO.File]::ReadAllText($localPatch) -notmatch '-new\n\+local change\n') { throw 'Wrong unstaged bytes.' }
            [IO.File]::WriteAllText($file,'new'+[char]10)
        }
        'FirmwareSyntax' {
            $names='st','c','h','verilog','xml','powershell'
            for ($i=0;$i -lt $names.Length;$i++){
                $name=$names[$i]
                if ($i -gt 0) {Invoke-DiffButton "file-$i"}
                Wait-DiffEvent 'diff-layout rows=' ($i+1)
                Wait-DiffCheck "visible source rows for $name" {
                    @((Get-DiffLayout).Keys -match '^diff-cell-\d+$' | Where-Object {
                        ([int]($_ -replace '^diff-cell-',''))%3 -eq 2
                    }).Count -gt 2
                }
                if ($CaptureImages) {[Threading.Thread]::Sleep(160)}
                Save-ImageFrame "$name-on"
                Invoke-DiffButton 'toggle-diff-color'
                Save-ImageFrame "$name-off"
                Test-SyntaxFrame $name
                Invoke-DiffButton 'toggle-diff-color'
            }
        }
        'Utf16' {
            Wait-DiffEvent 'byte-page page=1 format=Utf16Le offset=0'
            Resize-DiffWindow 960 740
            Wait-DiffCheck 'narrow UTF-16 controls' {
                $v=Get-DiffLayout
                $v.Contains('byte-mode') -and $v.Contains('byte-utf16') -and $v.Contains('byte-search') -and $v.Contains('byte-next')
            }
            Invoke-DiffButton 'byte-search'
            Send-DiffFieldText ByteSearch '跨页'
            Invoke-DiffButton 'byte-submit'
            Wait-DiffEvent 'page=1 format=Utf16Le offset=32766'
            Wait-ByteResult Hit 32766
            Wait-DiffCheck 'last wide-character row on page one' { (Get-LastPatchRange 'byte')[0] -gt 256 }
            Save-ImageFrame 'utf16-cross-page'
            Invoke-DiffButton 'byte-submit'
            Wait-DiffEvent 'page=2 format=Utf16Le offset=32782'
            Wait-ByteResult Hit 32782
            Invoke-DiffButton 'byte-prev-hit'
            Wait-DiffEvent 'page=1 format=Utf16Le offset=32766' 2
            Wait-ByteResult Hit 32766
            Invoke-DiffButton 'byte-close'
            Wait-BytePaint 1 Utf16Le
            Invoke-DiffButton 'byte-next'
            Wait-DiffEvent 'page=2 format=Utf16Le offset=32768'
            Save-ImageFrame 'utf16-continuation'
            Resize-DiffWindow 1460 925
            Invoke-DiffButton 'file-1'
            Wait-DiffEvent 'page=1 format=Utf16Be offset=0'
            Wait-BytePaint 1 Utf16Be
            Invoke-DiffButton 'byte-search'
            Send-DiffFieldText ByteSearch '混合'
            Invoke-DiffButton 'byte-submit'
            Wait-DiffEvent 'format=Utf16Be offset=10 '
            Wait-ByteResult Hit 10
            Invoke-DiffButton 'byte-side'
            Wait-ByteResult Summary
            Invoke-DiffButton 'byte-submit'
            Wait-DiffEvent 'format=Utf16Be offset=8 '
            Wait-ByteResult Hit 8
            Invoke-DiffButton 'byte-close'
            Wait-BytePaint 1 Utf16Be
            Save-ImageFrame 'utf16-opposite-orders'
            Invoke-DiffButton 'file-2'
            Wait-DiffEvent 'format=Hex offset=0'
            Test-ByteToolbar 1 Hex
            $center=$report.ByteToolbar[0].Buttons['byte-utf16']
            $probe.Click($center[0],$center[1],$false)
            $report.Controls.Add('byte-utf16')
            Wait-DiffEvent 'page=1 format=Utf16Le offset=0' 2
            Test-ByteToolbar 1 Utf16Le
            $probe.Click($center[0],$center[1],$false)
            $report.Controls.Add('byte-utf16')
            Wait-DiffEvent 'page=1 format=Utf16Be offset=0' 2
            Test-ByteToolbar 1 Utf16Be
            Invoke-DiffButton 'byte-mode'
            Wait-DiffEvent 'format=Hex offset=0' 2
            Test-ByteToolbar 1 Hex
            Invoke-DiffButton 'file-3'
            Wait-DiffEvent 'page=1 format=Utf16Le offset=0' 3
            Invoke-DiffButton 'byte-next'
            Wait-DiffEvent 'page=2 format=Utf16Le offset=32770'
            Invoke-DiffButton 'local'
            Wait-DiffEvent 'local-open'
            Wait-DiffEvent 'format=Utf16Le offset=0 readonly=false storage=Some\(WorkingTree\)'
            Wait-DiffCheck 'UTF-16 cannot be staged or discarded as rendered lines' {
                $v=Get-DiffLayout
                !$v.Contains('暂存选区') -and !$v.Contains('暂存此块') -and !$v.Contains('diff-wrap')
            }
            if ((Get-FileHash -LiteralPath (Join-Path $repo 'a-温度.st')).Hash -ne $report.FileHash) {throw 'UTF-16 working data changed.'}
        }
        'FullText' {
            Wait-DiffEvent 'diff-layout rows='
            Invoke-DiffButton 'diff-last-change'
            Wait-DiffEvent 'diff-change 2/2'
            Invoke-DiffButton 'diff-settings'
            Wait-DiffCheck '3 raw lines initially' {
                $v=Get-DiffLayout
                $v.Contains('diff-context-current-3') -and !$v.Contains('diff-reset')
            }
            Invoke-ContextChange 'diff-context-5' 5 2 'anchor Left number=192'
            Wait-DiffEvent 'diff-ready' 2
            # Do not navigate again: the original second edit must survive both reads.
            Invoke-ContextChange 'diff-full' 500000 1 'anchor Left number=192'
            Wait-DiffEvent 'diff-context lines=500000'
            Wait-DiffEvent 'diff-layout rows=225 hits=0'
            Wait-DiffEvent 'diff-context-anchor Left number=192'
            Wait-DiffCheck 'full file preserved the second edit anchor' { (Get-LastPatchRange)[0] -gt 140 }
            Invoke-DiffButton '查找'
            Send-DiffFieldText Find 'FULL_CONTEXT_HIDDEN'
            Wait-DiffEvent 'rows=225 hits=1 '
            Wait-DiffCheck 'previously hidden context was painted' {
                $visible=Get-LastPatchRange
                $visible[0] -le 124 -and $visible[1] -gt 124
            }
            Save-ImageFrame 'full-hidden-hit'
            Invoke-DiffButton 'leave-diff-input'
            Invoke-ContextChange 'diff-full-exit' 5 2
            Wait-DiffEvent 'diff-context lines=5(?:\r?$|\n)' 2
            Wait-DiffCheck 'previous context controls restored' { (Get-DiffLayout).Contains('diff-context-5') }
            Invoke-ContextChange 'diff-reset' 3 2
            Select-ContextFile 1 12
            Wait-DiffCheck 'regular view of large file' { (Get-DiffLayout).Contains('diff-full') }
            Invoke-DiffButton 'diff-full'
            Wait-DiffEvent 'diff-context lines=500000' 2
            Wait-DiffEvent 'large-file-preview'
            Wait-DiffEvent 'byte-page page=1 format=Utf8 offset=0 readonly=true'
            Invoke-DiffButton 'byte-full-exit'
            Wait-DiffCheck 'can leave the read-only fallback' {
                $v=Get-DiffLayout
                $v.Contains('diff-full') -and !$v.Contains('byte-jump') -and $v.Contains('diff-context-current-3')
            }
            Test-ContextOptions
            Invoke-DiffButton 'local'
            Wait-DiffEvent 'local-open'
            Wait-DiffCheck 'local full entry reachable' {
                $v=Get-DiffLayout
                $v.Contains('diff-full') -and $v.Contains('diff-cell-26') -and $v.Contains('diff-context-current-3')
            }
            Test-ContextSelection 'diff-cell-26' $true
            # Wait for each replacement projection. During reflow the staging
            # controls are hidden even when a stale anchor would later return.
            foreach ($round in 1..3) {
                $before=(Read-ProbeFile $timing).Length
                Invoke-DiffButton 'encoding'
                Wait-DiffCheck "encoding change $round keeps old selection cleared after layout" {
                    $events=Read-ProbeFile $timing
                    if ($events.Length -le $before -or $events.Substring($before) -notmatch '\tdiff-layout rows=\d+ hits=0 .*unified=false ') {return $false}
                    $v=Get-DiffLayout
                    $v.Contains('diff-cell-26') -and $v.Contains('diff-map') -and
                        !$v.Contains('diff-selection-menu') -and !$v.Contains('暂存选区') -and !$v.Contains('暂存此块')
                }
            }
            Test-ContextSelection 'diff-cell-26' $true
            Invoke-ContextChange 'diff-original' 4 1 'anchor Right number=19' -IgnoreCr
            Test-ContextSelection 'diff-cell-29' $false
            Invoke-ContextChange 'diff-reset' 3 1 'anchor Right number=19'
            Test-ContextSelection 'diff-cell-26' $true
            Invoke-ContextChange 'diff-full' 500000 1 'anchor Right number=19'
            Wait-DiffCheck 'local file has full source context' {
                ((Read-ProbeFile $timing) -split 'local-open')[-1] -match 'diff-layout rows=225 hits=0 '
            }
            Wait-DiffCheck 'local full view' { (Get-DiffLayout).Contains('diff-full-exit') }
            Invoke-DiffButton 'diff-cell-71'
            Wait-DiffCheck 'no partial staging from full context' {
                $v=Get-DiffLayout
                !$v.Contains('暂存选区') -and !$v.Contains('暂存此块')
            }
            if ((Get-FileHash -LiteralPath (Join-Path $repo 'a-main.st')).Hash -ne $report.FileHash) {throw 'Source changed during full context.'}
            if ((Invoke-SampleGit @('ls-files','--stage','-z')) -cne $report.IndexBefore) {throw 'Index entries changed during context reads.'}
        }
        'Binary' {
            Wait-DiffEvent 'byte-page page=1 format=Hex offset=0 readonly=false'
            Resize-DiffWindow 940 740
            Wait-DiffCheck 'compact binary pane' {
                $buttons = Get-DiffLayout
                $buttons.Contains('byte-search') -and !$buttons.Contains('byte-first')
            }
            Invoke-DiffButton 'byte-search'
            Send-DiffFieldText ByteSearch '55 55 55'
            Invoke-DiffButton 'byte-submit'
            Wait-DiffEvent 'format=Hex offset=32766 readonly=false'
            Wait-ByteResult Hit 32766
            Wait-DiffCheck 'last binary rows actually painted' { (Get-LastPatchRange 'byte')[0] -gt 2000 }
            Invoke-DiffButton 'byte-submit'
            Wait-DiffEvent 'format=Hex offset=32767 readonly=false'
            Wait-ByteResult Hit 32767
            Invoke-DiffButton 'byte-prev-hit'
            Wait-DiffEvent 'format=Hex offset=32766 readonly=false' 2
            Wait-ByteResult Hit 32766
            Invoke-DiffButton 'byte-close'
            Wait-BytePaint 1 Hex
            Invoke-DiffButton 'byte-next'
            Wait-DiffEvent 'byte-page page=2 format=Hex offset=32768'
            Wait-DiffCheck 'continuation at page top' { (Get-LastPatchRange 'byte')[0] -eq 0 }
            Resize-DiffWindow 1400 900
            Invoke-DiffButton 'local'
            Wait-DiffEvent 'local-open'
            Wait-DiffEvent 'byte-page page=1 format=Hex offset=0 readonly=false storage=Some\(WorkingTree\)'
            Wait-DiffCheck 'binary whole file stage only' {
                $buttons=Get-DiffLayout
                $buttons.Contains('暂存文件') -and !$buttons.Contains('暂存选区') -and !$buttons.Contains('暂存此块')
            }
            $disk = Invoke-SampleGit @('hash-object','--no-filters','--','firmware.bin')
            $before = Invoke-SampleGit @('rev-parse',':firmware.bin')
            Invoke-DiffButton '暂存文件'
            Invoke-DiffButton 'run-action'
            Wait-DiffEvent 'write-ok'
            if ((Invoke-SampleGit @('rev-parse',':firmware.bin')) -cne $disk) { throw 'Binary stage missed bytes.' }
            # The Git write is complete before the refreshed worktree has
            # painted. The old tab button can still be under a busy panel.
            Invoke-PaintedDiffStep '已暂存' -With 'diff-clean','diff-other-side' -Without '暂存文件','run-action'
            Wait-DiffCheck 'binary whole file unstage only' {
                $buttons=Get-DiffLayout
                $buttons.Contains('取消暂存文件') -and !$buttons.Contains('取消暂存选区') -and !$buttons.Contains('取消暂存此块')
            }
            Invoke-DiffButton '取消暂存文件'
            Invoke-DiffButton 'run-action'
            Wait-DiffEvent 'write-ok' 2
            if ((Invoke-SampleGit @('rev-parse',':firmware.bin')) -cne $before -or
                (Invoke-SampleGit @('hash-object','--no-filters','--','firmware.bin')) -cne $disk) {
                throw 'Binary unstage did not restore the index while preserving worktree bytes.'
            }
            $report.Checks['binary full stage and exact unstage'] = $true
        }
        default {
            Wait-DiffEvent 'large-file-preview'
            Wait-DiffEvent 'media-ready'
            Wait-DiffEvent 'byte-page page=1 format=Utf8 offset=0 readonly=true'
            Invoke-DiffButton '旧版'
            Wait-DiffEvent 'media-view Old'
            Invoke-DiffButton '新版'
            Wait-DiffEvent 'media-view New'
            if ($RapidNavigation) {
                # Do not pre-load the following pages. This also exercises
                # the first uncached request before its worker can finish.
                Wait-BytePaint 1 Utf8
                Invoke-ByteBurst 'byte-next' 3 Utf8
                Invoke-ByteBurst 'byte-prev' 1 Utf8
            }
            Invoke-DiffButton 'byte-next'
            Wait-DiffEvent 'byte-page page=2 format=Utf8 offset=32768'
            Wait-BytePaint 2 Utf8
            Invoke-DiffButton 'byte-prev'
            Wait-DiffEvent 'byte-page page=1 format=Utf8 offset=0 readonly=true' 2
            Wait-BytePaint 1 Utf8
            $last = [int][Math]::Ceiling($report.FileBytes / 32768.0)
            if ($Case -eq 'Rows') {
                Invoke-DiffButton 'byte-jump'
                Send-DiffFieldText ByteJump "#$last"
                Invoke-DiffButton 'byte-submit'
                Wait-DiffEvent "byte-page page=$last format=Utf8 offset=$(($last-1)*32768)"
                Invoke-DiffButton 'byte-close'
                Wait-BytePaint $last Utf8
                Invoke-DiffButton 'local'
                Wait-DiffEvent 'local-open'
                Wait-DiffEvent 'byte-page page=1 format=Utf8 offset=0 readonly=true storage=Some\(WorkingTree\)'
                Wait-DiffCheck 'dense working tree preview is read only' {
                    $buttons=Get-DiffLayout
                    $buttons.Contains('byte-jump') -and !$buttons.Contains('暂存文件') -and
                        !$buttons.Contains('暂存选区') -and !$buttons.Contains('暂存此块') -and
                        !$buttons.Contains('batch-files') -and !$buttons.Contains('recovery')
                }
            } else {
                Invoke-DiffButton 'byte-jump'
                Send-DiffFieldText ByteJump '0x10000'
                Invoke-DiffButton 'byte-submit'
                Wait-DiffEvent 'byte-page page=2 format=Utf8 offset=65536'
                Wait-ByteResult Hit 65536
                Invoke-DiffButton 'byte-close'
                Wait-BytePaint 2 Utf8
                Invoke-DiffButton 'byte-search'
                Send-DiffFieldText ByteSearch '跨页中文'
                Wait-ByteResult Summary
                Invoke-DiffButton 'byte-scope'
                Invoke-DiffButton 'byte-submit'
                Wait-DiffEvent 'byte-page-error'
                Wait-ByteResult Error
                Invoke-DiffButton 'byte-scope'
                Wait-ByteResult Summary
                Invoke-DiffButton 'byte-submit'
                Wait-DiffEvent 'byte-page page=2 format=Utf8 offset=65534'
                Wait-ByteResult Hit 65534
                Invoke-DiffButton 'byte-close'
                Wait-BytePaint 2 Utf8
                Invoke-DiffButton 'byte-search'
                Send-DiffFieldText ByteSearch 'TAIL_MARKER'
                Wait-ByteResult Summary
                Invoke-DiffButton 'byte-submit'
                Wait-DiffEvent "byte-page page=$last format=Utf8 offset=$($report.FileBytes-11) readonly=true storage=Some\((Temporary|Memory)Window\)"
                Wait-ByteResult Hit ($report.FileBytes-11)
                Wait-DiffCheck 'tail marker visible' { (Get-LastPatchRange 'byte')[0] -gt 90 }
                Invoke-DiffButton 'byte-close'
                Wait-BytePaint $last Utf8
                Invoke-DiffButton 'byte-mode'
                Wait-DiffEvent "byte-page page=$last format=Gb18030"
                Invoke-DiffButton 'byte-mode'
                Wait-DiffEvent "byte-page page=$last format=Hex"
                Wait-BytePaint $last Hex
                if ($RapidNavigation) { Test-ByteNavigation $last }
            }
            if ((Read-ProbeFile $timing) -match '\tdiff-layout ') { throw 'A partial file was interpreted as a patch.' }
            $report.Checks['no patch controls'] = !(Get-DiffLayout).Contains('diff-wrap')
            if (!$report.Checks['no patch controls']) { throw 'Large file fallback left text Diff controls active.' }
            if ($Case -in 'HugeLine','Bytes') {
                $windows = @(Get-ChildItem -LiteralPath $temporaryDir -File -Filter 'sg-blob-*.tmp')
                if ((Read-ProbeFile $timing) -match 'storage=Some\(TemporaryWindow\)' -and $windows.Count -ne 1) {
                    throw 'Expected one shared temporary window, regardless of page count.'
                }
                $report.WindowsBeforeSwitch = $windows.Count
                Invoke-DiffButton 'commit-1'
                Wait-DiffEvent 'diff-layout rows='
                Wait-DiffCheck 'switching commits releases private cache' {
                    !(Get-ChildItem -LiteralPath $temporaryDir -File -Filter 'sg-blob-*.tmp')
                }
            }
        }
    }
    if (($ReadOnly -or $Case -notin 'Blocks','Binary','ConflictResult','ConflictDraft','ExternalMerge') -and (Read-ProbeFile $timing) -match '\t(write-|error )') { throw 'Unexpected write or application error.' }
    if ($Case -ne 'Reader') {
        $report.HeadAfter = Invoke-SampleGit @('rev-parse','HEAD')
        $report.StatusAfter = Invoke-SampleGit @('status','--porcelain=v1','-z')
        if ($Case -eq 'MailImport' -and !$ReadOnly) {
            if ($report.HeadAfter -ceq $report.HeadBefore -or $report.StatusAfter) { throw 'Mail import left a dirty worktree or did not advance the branch.' }
        } elseif ($report.HeadAfter -cne $report.HeadBefore -or $report.StatusAfter -cne $report.StatusBefore) {
            throw 'The read-only acceptance case changed the fixture.'
        }
    }
    $report.Passed = $true
} catch {
    $report.Error = $_.Exception.Message
    $report.Passed = $false
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $run 'failure.json') -Encoding utf8NoBOM
    throw
} finally {
    try {
        try {
            if ($null -ne $probe.Child -and ($expectDirectExit -or $probe.RequestClose())) {
                $null = $probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) { $report.ExitCode = $probe.Child.ExitCode }
            }
        } finally { $probe.Dispose() }
    } catch {
        $report.Passed = $false
        $report.CleanupFailure = $_.Exception.Message
        if (!$report.Contains('Error')) { throw }
        Write-Host "Window cleanup failed: $($report.CleanupFailure)"
    } finally {
        $report.Forced = $probe.Forced
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed = $false }
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
    }
}
if (!$report.Passed) { throw 'Private Diff window did not exit normally.' }
Write-Host "PASS $Case, $($report.Checks.Count) checks, $($report.Controls.Count) measured controls."
