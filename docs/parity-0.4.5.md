# v0.4.5 功能与交互差异清单

对照 [SourceGit v2026.26](https://github.com/sourcegit-org/sourcegit/tree/50d7101d461be04c6871f8fbe9a2ed53c7633689)。原版提交 `50d7101d` 和 AvaloniaEdit `ddf00a91` 保留在相邻的参考仓库。操作入口见[使用指南](release-0.4.5.md)。本页按用户完成一项工作的过程核对功能，也包括在 Rust 版本中采用的不同做法和目前不能执行的步骤。

本版增加网络共享检出后的文件核验。提交图双击优先选择已有的本地分支，分支树按同级文件夹优先排列。详细行为见[双击操作](double-click.md)和[分支检出](checkout-performance.md)。

## 如何核查

原版 `src` 下共有 770 个跟踪文件，其中命令 91 个、模型 80 个、视图模型 137 个、视图 335 个、原生层 4 个、AI 6 个、转换器 10 个、应用根目录 8 个、资源 99 个。把同名文件按主要职责归入 45 个领域，再检查原版入口、Rust 实现和 Windows 场景的对应关系。一个回归用例可以涉及多个领域。文件数和场景数都不能换算为功能完成率。

```powershell
$report = .\scripts\compare-upstream.ps1 -Detailed
$report | Select-Object Tag, Commit, Files, Domains, WindowsScenarios, NoDesktopCoverage
$report.Areas | Where-Object Id -eq 'W04' | Format-List
```

脚本读取官方固定提交的文件清单，核对 `scripts/sourcegit-scope.json` 中的原版分类、实际存在的 Rust 路径及 `scripts/window-matrix.ps1` 中的全部场景名称。它不启动 Windows 回归。表格只列出代表性场景，完整映射可在 `WindowsCases` 查看。实际是否通过应以对应 EXE 的验收结果为准。使用方法见 [Windows 验收](windows-acceptance.md)。

## 优先检查的使用路径

- 在多个工作空间和 Worktree 间跳转，确认窗口、草稿和状态属于正确的检出。重点看 D01、W01 至 W06、O01。
- 从提交图筛选路径再比较分叉分支，隐藏两端后切换标签。重点看 H01、H03、H04。实际比较必须沿用所选对象，不能把列表行号当作提交 ID。
- 处理长行、混合编码、图片与三方冲突，检查最终选择的原始内容。重点看 F01 至 F06、O06。
- 有网络或外部程序时分别检查预览、明确确认和可恢复范围。测试用本地文件传输、回环模拟服务和替身进程，不能推断真实托管服务、第三方程序或签名设备已经验证。

## 桌面与原生窗口

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| D01 [启动、单实例与原生窗口](windows-desktop.md)<br>Launcher / Windows | 可从目录、文件或 Worktree 打开。已保存标签按工作树身份恢复。独立窗口和只读窗口能查看指定提交或比较。写入中阻止退出，退出前检查草稿，可重试或另存会话。重新打开[最近关闭的标签](recent-tabs.md)会核对此前取得的检出身份。 | 仍限 Windows 同一用户的桌面会话。未核验不同权限进程和跨屏热插拔。关闭记录只在当前进程内，未取得稳定目录身份时无法识别完全同路径的替身。 | `instance`、`companion`、`checkout-restart`、`snapshot-window` |
| D02 [快捷键、命令面板与焦点](windows-desktop.md)<br>Hotkeys / LauncherPagesCommandPalette | 两套快捷键，支持[侧键切换标签](desktop-navigation.md)。Ctrl+P 可按仓库、引用、提交、文件和命令搜索，单冒号按标签定位，双冒号查当前工作空间的关闭记录。Rust 方案中 Ctrl+Shift+T 重开一项。多选提交的键盘菜单只处理已标记的提交。[自定义功能键](function-keys.md)可直接打开常用界面。按 Ctrl+Shift+A 后可以在当前空间和所有可恢复的工作空间之间切换搜索范围。 | 可分配 F2、F4、F6 至 F9。两套键盘布局共享这些分配。HEAD 目录最多载入 50,000 项或 16 MiB。`//` 另查本地变更，含未跟踪文件，不查询忽略的目录。 | `desktop-navigation`、`checkout-restart`、`file-finder`、`changed-files`、`function-keys` |
| D03 [设置、外观、本地化与可访问性](windows-desktop.md)<br>Preferences / ThemeOverrides | 系统、明暗主题、强调色、增强对比度、界面字体与独立代码字号。图中标签、日历、时制和双栏布局可配置。 | 无完整多语言资源包和主题文件编辑器。字号调整不等于全局缩放。可跟随 Windows 高对比度开关，未实测切换系统主题、真实输入法候选窗和读屏器。 | `preferences`、`legibility`、`history-layout` |
| D04 [终端与外部编辑器](external-merge.md)<br>Windows / ShellOrTerminal | 可选终端、文件和[目录编辑器](folder-editor.md)。Ctrl+Shift+E 打开当前工作树。[总览](catalog-tools.md)顶部的终端以用户主目录启动，仓库行上的按钮使用该行目录。外部比较读取临时副本，冲突可交给指定的三方工具。 [文件管理器](catalog-tools.md)默认跟随 Windows 目录关联，可通过 Arke v1 接口定位目录与选中文件。 | 仅使用本机注册信息和固定参数。其他接管程序的文件选中行为取决于其系统接口。终端和编辑器能自行改动文件。 | `programs`、`folder-editor`、`catalog-tools`、`diff-ExternalMerge` |
| D05 [操作日志、提示与任务取消](activity.md)<br>LauncherPage / CommandLog | 命令计时、慢命令、失败、取消、通知和按当前标签或同次请求筛选。使用进程内编号，支持复制过滤结果。 | 未归类的命令显示为其他。不留存原始参数、完整输出和永久日志。请求时间跨度只覆盖仍在列表内的命令。 | `activity`、`activity-scope`、`sync` |
| D06 [在线自更新](upgrades.md)<br>SelfUpdate | 可用独立脚本验证编译器及依赖升级和便携包完整性。 | 应用内在线检查、跳过某版、下载和安装均未实现。开发工具升级演练与应用更新是不同流程。 | 无对应桌面用例 |
| D07 [其他平台原生层](architecture.md)<br>Linux / MacOS | 区分平台相关的窗口与文件处理，交付目标固定为 Windows x64。 | 无 Linux、macOS 的完整原生窗口、打包、签名及验收。 | 无对应桌面用例 |

## 多仓库和关联工作树

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| W01 [仓库树、分组、收藏与扫描](windows-desktop.md)<br>Welcome / RepositoryNode | 按父子分组浏览和折叠，批量分组、颜色收藏、扫描目录、重关联失效路径。可[拖到分组或仓库行](catalog-register.md)登记已有仓库，或按行输入路径。确认后只登记，不开标签。保存失败保留选择，重试时再核对身份。[更新已保存的仓库路径](workspace-relink.md)时可同时处理同一旧目录所在的多个工作空间。 | 默认只改当前空间。重关联不会移动目录、修复 Git 登记或转移草稿。路径预览限 128 个本机位置。真实资源管理器拖放和跨权限交互需另行验证。 | `workspace`、`workspace-batch`、`workspace-tree`、`catalog-register`、`workspace-relink` |
| W02 [工作空间与会话](windows-desktop.md)<br>Workspace / ConfigureWorkspace | 创建、复制、改名、排序、调整工作空间颜色与启动策略。可[继续上次的标签](workspace-resume.md)，[移动指定标签到另一空间](workspace-transfer.md)或从本空间的[关闭记录](recent-tabs.md)恢复。移交前检查来源、目标、草稿和未合并索引。总览中关闭当前项后，返回时加载相邻标签。使用 `:*` [跨空间查找标签](workspace-scale.md)，可按空间、别名、分组和路径选择。 可[用键盘或右键菜单重排标签](desktop-navigation.md)，不能跨越固定区边界。 | 跨空间搜索最多显示前 256 项。标签移交只在主窗口更新会话。提交草稿由当前进程暂存，退出后不承诺恢复。工作空间导出不带凭据、命令、关闭记录和草稿。 | `workspace-profile`、`workspace-resume`、`workspace-transfer`、`checkout-restart`、`workspace-tabs`、`workspace-tabs-readonly`、`tab-order`、`tab-order-readonly` |
| W03 [状态摘要、缓存与监听](workspace-scale.md)<br>Repository / Watcher | 小目录自动检查，大目录优先检查可见项。可暂停、继续、只重试失败项，或在暂停时[单独刷新所选仓库](workspace-refresh.md)。后台按工作树区分监听和草稿，缓存淘汰后恢复比较。 | 尚未检查的仓库不参与分支和状态匹配。共享盘、长时间休眠和多机文件锁仍需实测。 | `workspace-checks`、`workspace-refresh`、`manual-summary`、`tab-cache` |
| W04 [关联工作树](parity-worktrees.md)<br>AddWorktree / CheckoutAsWorktree | 根据分支、提交、标签和跟踪关系预填新树。新建时支持[相对路径与目录名回填](worktree-path.md)，预览核对绝对目标。管理器可定位占用、比较、锁定、移动、移除、修复和检查过期登记。可按[有修改、冲突、待同步和不可用](worktree-detail.md)筛选登记，按分支、目录或冲突优先排序。刷新和排序后按路径恢复选择。使用资源管理器查看工作树前，再次校验列表中登记的检出身份。 状态检查每轮最多同时等待两项查询，选中项优先。 默认折叠工作树。单击只选择，双击或按 Enter 打开或复用标签。 | 待同步依据本地上游记录。刷新后目标不再匹配时需要重新选择。移动和移除仅适用于符合条件的关联工作树。分离 HEAD 需要另有引用保护，移动后核实身份才接收原草稿。 | `worktree`、`worktree-path`、`worktree-move-draft`、`linked-open`、`worktree-filters`、`worktree-filters-readonly`、`worktree-sort`、`worktree-sort-readonly`、`sidebar-gestures` |
| W05 [分支、占用与说明](parity-worktrees.md)<br>BranchTree / EditBranchDescription | 双向定位分支和工作树。[固定本地分支](pinned-branches.md)按仓库共享顺序，在分支管理器按需查看[领先和落后](branch-distance.md)数量。可将分支与上游一起包含或排除，也可直接[比较上游与本地](compare-selection.md)。支持说明及本地批量审查。 分支组与分支目录默认折叠，搜索临时展开。双击远程分支可[建立同名本地跟踪分支](double-click.md)。 | 分支计数只使用本机数据，浅历史和无效映射不能当作同步。两次刷新之间删除又同名重建的分支会沿用固定项。批量删除限已合并且未被占用的本地分支。 | `ref-browser`、`pinned-branches`、`branch-distance`、`compare-selection`、`reference-review`、`sidebar-gestures`、`branch-double`、`branch-double-readonly` |
| W06 [检出与跟踪](checkout-advance.md)<br>Checkout / CheckoutAndFastForward | 本地分支支持双击直接切换或显式预览。遇无关修改时先确认。分离 HEAD、跟踪检出和快进保留各自预览。可[比较真实检出耗时](checkout-performance.md)。 | 不隐式抓取或储藏。占用时转到对应工作树，存在覆盖风险时停止。写入开始后不可取消，快进失败会报告部分完成。 | `checkout-direct`、`checkout`、`checkout-advance`、`worktree-parity`、`sidebar-gestures`、`branch-double`、`branch-double-readonly`、`history-double` |
| W07 [标签](reviewed-references.md)<br>TagsView / DeleteMultipleTags | 轻量和附注标签、从标签打开工作树、批量预览与本地恢复、发布单个新远程标签。 | 不覆盖同名远程标签。批量管理限本地，标签布局与原版的独立视图有别。 | `commit-menu`、`reference-review`、`context-sync` |

## 提交图、历史和版本浏览

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| H01 [提交图、筛选、搜索与导航](parity-history.md)<br>Histories / HistoryFilter | [定位 HEAD](graph.md)核对当前分支并展开侧栏，回顶只滚动。支持跨页连线、首父、父子跳转、高亮、组合引用、访问记录、作者列拖动、两种日期和多选复制。改动行可用字面或显式 Git 扩展正则。隐藏详情时延迟内容读取。选定提交后可[按视口高度翻页](history-page.md)。可[仅在列表内定位父子提交](history-list-neighbours.md)，保留筛选、首父和历史范围。 在多选时按屏扩展范围，或按 [F12 找回选中行和图节点](graph.md)。 在同一摘要或节点上双击，可[优先切换到指向该提交的本地分支，没有时才创建临时分支](double-click.md)。 | 列表内导航仅查询已经加载的真实直接关系。稀疏结果不虚构连线，深页查询可能变慢。改动行正则按 Enter 执行，采用 Git 扩展正则语法。 | `history`、`history-wide`、`history-correctness`、`history-style`、`history-neighbours`、`history-page`、`history-page-readonly`、`history-reveal`、`history-reveal-readonly`、`history-marks`、`history-marks-readonly`、`history-double` |
| H02 [提交详情、签名与作者](commit-signature.md)<br>CommitDetail / CommitSignInfo | 提交详情列出作者、提交者、消息、父提交和统计，提交图可独立开关两种时间和[本地作者图案](graph.md)。正文中的本地 ID 可定位并返回。用户可选公钥核验 SSH 签名。多选支持完整 ID、短 ID 加摘要或仅摘要。 | 公钥匹配不能证明签名者身份。OpenPGP 和 X.509 仅识别格式。图案不联网，可能重复，不能用来证明身份。多选复制上限 16 MiB。 | `commit-info`、`commit-signature`、`history-style`、`history-correctness` |
| H03 [版本间对照与分支比较](merge-base-comparison.md)<br>Compare / RevisionCompare | 直接比较、共同祖先、固定 A/B、交换、工作树与引用互比。分支管理器支持比较上游和任意本地分支。[分叉列表](comparison-pages.md)排除合并和等价补丁，两侧分别翻页、取消和恢复位置，候选保留原始有序端点。 | 无共同祖先时只能直接比较。每侧每页最多 512 条，每个标签最多保留 64 组位置。本地候选列表不直接执行拣选。 | `compare-selection`、`comparison-pages`、`comparison-pages-narrow`、`merge-base-cache` |
| H04 [目录历史、文件历史与追溯](parity-history.md)<br>DirHistories / FileHistories / Blame | 目录历史遵循路径过滤。[文件历史](file-revisions.md)可查看当时文件、该次相对第一父提交的改动或指定 A/B 两次版本。[逐行追溯](blame-navigation.md)可继续追到一行的来源、查看上一版、忽略空白和后退前进。普通窗口可以按[两个历史版本的次序导出补丁](file-pair-patch.md)。 | 复用当前标签。目录不自动跟踪改名。追溯不接入二进制、超长行和 LFS 指针，删除后同名重建的文件不会自动连接到先前历史。 | `revision`、`history`、`diff-Inspect`、`file-revisions`、`file-revisions-readonly`、`file-pair-patch` |
| H05 [版本文件树、单文件导出与归档](commit-archive.md)<br>RevisionFiles / Archive | 版本文件树、跨目录检索、单文件另存、整次提交或目录导出为 ZIP。 | 文件树检索有数量和字节上限。归档仅 ZIP，子模块与 LFS 不会自动展开。 | `revision`、`commit-info`、`file-finder` |
| H06 [统计分析与图表](parity-history.md)<br>Statistics / Chart | 按作者、周、月和路径汇总，作者排名及明细与所选周期一致，可选取固定分支快照下钻明细，不改变主图筛选。 | 受统计样本上限约束，图表布局与原版不同。只依据本地提交，不推断工时。 | `revision` |

## Diff、暂存和冲突

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| F01 [文本 Diff 与变化导航](parity-diff.md)<br>TextDiffView / BlockNavigation | 统一与双栏、词内标记、变化导航和[跳行预览](diff-jump.md)，跨行选择、筛选时的复制保护、边缘自动滚动、全文上下文、[整词及正则查找](text-diff.md)和代码着色。支持[原版阅读](diff-context.md)预设。可[按仓库保存默认值](diff-profile.md)，正文支持[键盘选区与本栏全选](diff-keyboard-selection.md)。关闭自动换行后可拖动双栏中缝或双击恢复等宽。 支持[查找选区](diff-find-selection.md)和[前后文件导航](diff-adjacent.md)。 | 未定制时默认 3 行上下文，保留行尾 CR 差异。原版默认 4 行并忽略行尾 CR。全选跳过折叠内容和补齐空行。文本选区不能直接用于写入，极长行和复杂词元的着色会降级。 | `diff-Reader`、`filtered-selection`、`diff-DiffScroll`、`diff-LongLine`、`diff-jump`、`diff-jump-readonly`、`diff-profile`、`diff-selection`、`diff-selection-readonly`、`diff-regex`、`diff-regex-readonly`、`diff-adjacent`、`diff-adjacent-readonly`、`diff-find-selection`、`diff-find-selection-readonly` |
| F02 [图片与 LFS 图片](image-diff.md)<br>ImageDiffView / LFSImageDiff | 并排、连续叠加、分割和像素对照，含透明、异尺寸、跨改名的历史版本。切到其他标签释放像素，回到仍在缓存中的比较时按原提交和路径读取。可在历史图片和原始字节间切换。 | 大视口和变化地图可能降采样。历史文件对照保留 LFS 指针。普通图片 Diff 可使用已核验的本机 LFS 对象。跨屏映射及更多格式仍待验证。 | `image-blend`、`file-picture`、`file-picture-readonly`、`diff-ImageLfs` |
| F03 [二进制、大文件与编码](paged-reader.md)<br>BinaryFileViewer / BinaryFile | 大文件分页、UTF-16、跨页搜索、字节和偏移复制。连续翻页和切换编码会衔接在途请求。历史整份文件、两次版本和普通变更都支持只读字节阅读。 | 超大对象的首次远距离定位仍有流式读取成本。按字节分页不提供完整行匹配和局部写入。 | `diff-Bytes-burst`、`page-selection`、`reader-refresh`、`file-revisions`、`file-picture` |
| F04 [变更树、选择和暂存](stage-file.md)<br>WorkingCopy / ChangeCollection | 工作区与索引双列表，保留单列表选项。支持拖放、目录、多选、按行与块操作。单文件确认绑定文件、路径、索引和 HEAD。空白侧可切换到有变化的另一侧，空提交与相同快照有各自的提示。 浏览相邻变更遵循列表可见顺序，工作区和暂存区保持分开。 | 部分特殊文件和不可复核的内容拒绝操作。外部进程仍可能在最终复核和 Git 写入之间改动文件。 | `stage-file`、`empty-preview`、`partial-approval`、`working-panes`、`diff-adjacent`、`diff-adjacent-readonly` |
| F05 [补丁生成、导入和应用](mail-import.md)<br>PatchGenerator / Apply / Am | 选区、文件、多文件补丁的导出、检查、应用和恢复。支持按提交导出邮件补丁及隔离试应用。[文件历史补丁](file-pair-patch.md)按 A 到 B 的方向在隔离目录生成和核对，再显式确认导出。 | 文件历史补丁需选择仓库及关联树之外的新文件。只读窗口没有导出入口。邮件格式、作者元数据、体积及线性提交链有明确限制，遇到冲突终止预演。 | `diff-Patch`、`diff-MailPatch`、`diff-MailPatch-readonly`、`file-pair-patch`、`file-pair-patch-readonly` |
| F06 [冲突解决与外部差异工具](parity-conflict-result.md)<br>MergeConflictEditor / MergeTool | 冲突阶段及三栏对齐、按块选择、不同标记宽度复核、内置结果编辑、草稿保护、外部工具和撤销。未解完也能只读预览草稿，在预览中跳转剩余块。完整文本复制保留原始行尾。 | 整份编辑只处理可无损往返的文本。外部三方工具限指定程序和小文件，已测模拟程序，未测厂商安装。 | `conflict-partial`、`diff-ConflictResult`、`diff-ConflictResult-readonly` |

## 本地操作与恢复

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| O01 [提交、模板与规范化消息](commit-drafts.md)<br>WorkingCopy / ConventionalCommitMessageBuilder | 多行提交、规范化说明、历史消息、手动模板、摘要长度提示、Sign-off 尾注与可撤销草稿。确认后冻结文字，退出前保护未应用的助手字段与提交草稿。 | 默认草稿在进程内保留。可在 Windows 主窗口手动保存一份[本机副本](commit-copy.md)，不自动同步或保证换机恢复。模板不执行脚本。没有复刻原版完整模板语言或全部提交选项。 | `commit-composer`、`commit-copy`、`draft-guard`、`ui-chinese-commit` |
| O02 [储藏、恢复与丢弃](local-refs-and-stashes.md)<br>StashesPage / Discard | 提供不同储藏范围、恢复为分支、应用、删除、丢弃已跟踪内容及恢复点。 | 没有默认自动保存并重放、清空所有储藏或忽略文件清除。恢复点需自行保管。 | `stash`、`recovery` |
| O03 [合并、变基、还原与拣选](group-replay.md)<br>Merge / Rebase / CherryPick | 原生单项合并、变基、拣选、还原及继续、跳过和中止。支持选中 2 至 64 个连续单父提交，按真实父链预演拣选与还原。 | 多目标合并、合并提交主线选择、自动储藏及不提交模式仍有差距。批量冲突、空结果或父链缺口会停止。 | `sequence`、`group-replay`、`commit-menu` |
| O04 [历史重写与交互式变基](reviewed-references.md)<br>InteractiveRebase / ResetWithoutCheckout | 直线历史重写、软重置、混合重置和受限的保留工作区模式，支持审阅并移动未检出分支并保留恢复引用。 | 没有强制替换工作树、任意合并历史重写和完整脚本编辑。需逐次核对恢复引用与重写目标。 | `reset`、`interactive`、`reference-review` |
| O05 [二分查找](bisect.md)<br>Bisect / BisectStateIndicator | 在独立裸仓库二分，可判定、跳过、撤销及恢复会话。 | 不会把用户的工作树切到候选，也不自动运行项目脚本或接管现有原生二分会话。 | `bisect`、`readonly` |
| O06 [清理与特殊索引标记](untracked-restore.md)<br>AssumeUnchangedManager / Cleanup | 查看和管理特殊索引位，复核同秒等长改写与旧标记的隐藏风险。可将明确选中的未跟踪文件移到本机恢复点，核对对象占用并为缺失的 Git 提交图缓存生成预览。 | 移出仅限 Windows 同卷普通文件。没有递归或忽略项强删，不执行立即过期的 GC。缓存与可视化提交图用途不同。 | `index-flags`、`index-times`、`untracked-restore` |
| O07 [Git Flow](gitflow.md)<br>InitGitFlow / GitFlowStart / GitFlowFinish | 本地初始化 classic Git Flow，可开始功能、发布和热修复分支，按选定基线检查结束条件。 | 结束要求相关目标可快进或已指向结果，保留来源分支。未处理分叉合并、外部扩展或自动推送。 | `gitflow` |

## 协作、远程和仓库设置

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| R01 [克隆、仓库初始化与受信任目录](clone-options.md)<br>Clone / Init / TrustRepository | 普通或裸仓库初始化和克隆。支持指定分支、深度、仅此分支和标签策略。显示进度并允许取消。 | 拒绝不明确的分支目标。没有自动修改全局 safe.directory 或提供任意自由参数输入。实测限本机传输。 | `connect`、`clone-options` |
| R02 [远程设置、抓取与拉取](sync.md)<br>Remote / FetchInto / PruneRemote | 管理远程与上游，支持普通抓取、指定跟踪分支、快进空闲本地分支和仅快进拉取。遇到远程前缀歧义须明确选择。 | 未实现定时自动抓取、批量裁剪引用和所有拉取整合策略。授权、断线和远程回滚需要真实服务验证。 | `sync`、`connect`、`context-sync` |
| R03 [上游与推送](sync.md)<br>Push / PushRevision / PushTag | 支持当前分支上游推送，审阅指定分支、提交或单个标签并首次发布到新远程引用。 | 定向发布不覆盖同名远端对象。无批量推送、镜像或无条件强推。取消后要另行核对服务端。 | `sync`、`context-sync` |
| R04 [SSH 和凭证交互](sync.md)<br>Askpass / SSHKeyHelper | 依赖已配置的 Git 客户端和现有凭据环境。对话框不要求输入或保存 SSH 私钥。 | 没有应用内 Askpass 助手、逐远程私钥设置或真实认证验收。提交签名核验不能替代 SSH 登录测试。 | 无对应桌面用例 |
| R05 [子模块](parity-submodules.md)<br>SubmodulesView / UpdateSubmodules | 子模块清点、初始化、更新、状态和版本比较。支持两步添加、URL 与跟踪分支管理，确认后才登记父仓索引。 | 没有完整的移动、删除、反初始化和无限制递归更新流程。外部协议、真实服务器与嵌套异常仍需更多环境。 | `modules`、`submodule-edit` |
| R06 [Git LFS 对象、传输和锁](parity-lfs.md)<br>LFS / LFSLocks | 识别 LFS 指针和规则，验证本地对象，检查图片、导入符合 ID 的文件并展开到当前工作树。 | 不自动下载或覆盖缓存，不提供完整服务端拉取、推送、锁定及清理。完整 Git LFS 客户端是扩展测试条件。 | `modules-lfs`、`lfs-object`、`diff-ImageLfs` |
| R07 [仓库配置与忽略规则](repository-settings.md)<br>RepositoryConfigure / AddToIgnore | 本仓身份、换行、跟踪与变基配置、分支说明和本地排除规则。显示配置作用域，确认前复核。 | 不编辑全局凭据、任意 Git 配置、完整签名策略或仓库指定的可执行命令。部分配置由关联工作树共享。 | `repository-settings` |
| R08 [托管平台与议题关联](parity-history.md)<br>IssueTracker / CommitLink | 在详情中按本地配置生成 GitHub.com、GitLab.com 提交、议题及合并请求链接，可预览或复制。 | 未接入任意托管地址模板、在线 API 或自动创建合并请求。未发送真实项目数据。 | `revision` |

## 扩展和实现基础

| 功能与原版入口 | 本版行为 | 剩余差异与验证边界 | 代表性场景 |
| --- | --- | --- | --- |
| X01 [自定义动作与模板引擎](custom-actions.md)<br>ExecuteCustomAction / TemplateEngine | 从仓库、提交、引用和本地文件上下文展开独立参数。本机 EXE 需要用户配置并确认，显示限长输出，可请求停止。 | 无仓库自动动作、Shell 模板和脚本求值。外部程序权限、子进程和网络行为不受本应用沙箱约束。 | `custom-actions` |
| X02 [AI 辅助](commit-drafts.md)<br>AIAssistant / Service | 可用固定回环地址的兼容聊天服务生成提交草稿。用户先预览文件清单或显式选择的暂存补丁，再确认发送，采用草稿后仍需单独提交。 | 仅测试本机模拟服务。没有云端密钥存储、多供应商自动探测、工具调用和远程聊天。模型质量与服务端数据策略由使用者评估。 | `local-model` |
| X03 [Git 命令执行与基础数据](architecture.md)<br>Command / QueryGitCommonDir | 以 Git CLI 为语义边界，按独立参数传递，支持 NUL 路径、代次取消、稳定目录身份、私有与公共 Git 目录以及长路径。 | Git 行为依赖版本、仓库配置、钩子和过滤器。对外部并发写入不能提供跨所有工具的事务保证。 | `ui-chinese-commit`、`checkout-identity`、`history` |
| X04 [界面基础组件与转换](windows-desktop.md)<br>ControlExtensions / Converters | GPUI 虚拟列表、图标、滚动条、主题、文本输入、键盘与缩放适配，Windows 进程和标题栏使用原生接口。 | 使用原生窗口和自绘客户区。键盘可达性、读屏器、触控板手势、跨屏与高刷新率显示器没有完成物理设备矩阵。 | `responsive`、`desktop-input`、`legibility` |

## 复核中发现并修正的差异

- [命令所属的目录](catalog-tools.md)和[目录编辑器](folder-editor.md)分别核对总览、当前标签和右击标签。处理请求时会复查当前工作空间、原标签和面板。
- [工作空间移交](workspace-transfer.md)和[关闭记录](recent-tabs.md)把草稿与原工作树对应。移交成功后来源只保留目录项，重新打开关闭的标签时检查同路径目录替换。
- [分叉列表](comparison-pages.md)记录两侧各自的页与选择。未提交的搜索表达式不会在恢复比较时自动运行。
- [文件历史](file-revisions.md)按版本取得真实路径，支持历史图片和原始字节。追溯以原文件是否适合按行读取为准，查看其他历史版本不会额外授予写权限。

- [工作树移动与归属](worktree-ownership.md)记录不同仓库使用同一路径、移动后关闭再打开和关联树登记失效时的行为。已验证过的目录不能静默指向它的父仓库。
- [历史查询与统计](history-correctness.md)记录错误 ID、跨分支删除记录、当前与上游的历史范围及按周期统计。另见[宽图性能与窗口复测](graph-wide-performance.md)。
- [选择与刷新](parity-diff.md)记录哪些选择可以暂存、哪些内容有完整证据可恢复阅读位置。刷新后会重新验证写入资格。
- [会话关闭与文件查找](windows-desktop.md)记录会话文件被占用或更新、未跟踪文件和同一文件双侧修改的行为。

## 尚不能用本机验收替代的工作

1. **外部服务与凭据** 需要独立核验。真实 HTTPS、SSH、代理、托管平台以及 LFS 锁服务需要各自的授权测试环境。当前仅对已有本地配置做检查或显式调用。
2. **硬件与辅助技术** 仍需实机验收，尤其是中文输入法候选窗、跨 DPI 屏幕、读屏器、不同 GPU、触控板和硬件签名器。
3. **写入范围** 保持受限。强制推送、强制删除、任意根目录清理、跳过审批的批量写入和复杂合并历史重写均未开放。现有保护只适用于文档所述路径。
4. **交付范围** 限于本机。当前提供 Windows x64 本地便携包。未实施应用内联网自更新、安装器签名、对外发布和非 Windows 交付。
