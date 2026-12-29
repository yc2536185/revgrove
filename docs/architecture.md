# 从 SourceGit v2026.26 到 Rust 桌面客户端

## 基线和边界

行为基准为 [sourcegit-org/sourcegit 的 50d7101d](https://github.com/sourcegit-org/sourcegit/tree/50d7101d461be04c6871f8fbe9a2ed53c7633689)，AvaloniaEdit 子模块为 `ddf00a91dc0da29b85c79b85c9583860213a99ff`。RevGrove 独立维护，以受控的源码快照为起点。上游参照、依赖许可与公开范围见 [NOTICE](../NOTICE.md)。

### 原版如何组织工作

| 范围 | v2026.26 可复查的实现 | 重构取舍 |
| --- | --- | --- |
| 入口与窗口 | [工程配置](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/SourceGit.csproj) 使用 .NET 10、Avalonia 11.3.22。[App](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/App.axaml.cs) 负责进程角色、IPC、启动和资源。[Launcher](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/ViewModels/Launcher.cs) 管理工作空间与页面 | 把窗口生命周期、启动参数、配置目录和标签生命周期分开。保留再次启动定位已有窗口及独立工作空间的行为 |
| 仓库协调 | [Repository](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/ViewModels/Repository.cs) 组织打开、分支、历史、工作树、子模块、储藏和本地变化的刷新。[Watcher](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Models/Watcher.cs) 区分普通仓库和独立 Git 目录 | 以工作树为活动上下文。公共目录承担共享引用、复用提交及写入串行化，私有 Git 目录和索引分别刷新 |
| Git 进程 | [Command](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Commands/Command.cs) 处理 Git 启动、输出、编辑器和取消。[QueryCommits](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Commands/QueryCommits.cs) 构造 log 格式和过滤条件 | 沿用 Git CLI，采用分项参数、NUL 序列、独立取消对象和有界输出。路径、提交消息和二进制补丁不经过 shell 拼接 |
| 提交关系 | [CommitGraph 模型](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Models/CommitGraph.cs) 描述路径、连接、颜色及高亮，[绘图控件](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Views/CommitGraph.cs) 负责呈现 | 将拓扑布局从 UI 中抽出。提交按完整对象 ID 关联，父提交跨页保留待接续状态，只为视口绘制线段。稀疏命中列表隐藏连接线，防止把两条无直接父子关系的结果误连 |
| Diff | [DiffResult](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Models/DiffResult.cs)、[TextDiffContext](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/ViewModels/TextDiffContext.cs) 和 [TextDiffView](https://github.com/sourcegit-org/sourcegit/blob/50d7101d461be04c6871f8fbe9a2ed53c7633689/src/Views/TextDiffView.axaml.cs) 共同处理差异、交互和绘制 | 唯一写入依据是原始字节、行号和复核后的对象。编码、搜索、双栏配对、折叠、长行截取和换行是可替换的显示层 |

原版的优势在于完整的 Git 工作流、成熟的文本控件、平台适配和长期积累的边界处理。重构风险集中在自绘输入与焦点、Windows Git 子进程成本、超大文件和工作树并发。以隔离仓库中的实际行为验证这些风险，不能仅由语言或代码行数推断性能。

## 选型结论

| 关注点 | Rust + GPUI | Rust + egui | Rust + Tauri |
| --- | --- | --- | --- |
| 关系图和 Diff | 自绘图形、虚拟列表、命中位置共享 Rust 数据。当前已经完成 Windows 实测 | 即时模式适合先验证图形和小型工具，复杂编辑、焦点和滚动仍需专项实现 | 可以使用现成网页编辑器与图形库，需设计跨 WebView 的分页传输及对象生命周期 |
| Windows 桌面 | 使用 Win32 窗口与 GPU 绘制，复用文件对话框、DWM、系统输入。自绘控件的可访问性需要逐项补齐 | 原生窗口集成灵活。应独立验证长列表、中文编辑、窗口外观与键盘体验 | Windows 使用 WebView2，要在目标环境核对运行时、渲染进程及分发方式 |
| 适合重新评估的条件 | 固定版本可编译，关键交互和长列表验收能持续通过时保持主线 | GPUI 后端遇到明显兼容性或维护障碍，且工作集中在图形交互时优先做原型 | 文本编辑、可访问性和团队前端生态的收益足以承担多进程与序列化成本时优先做原型 |

上述对照是架构判断。GPUI 项目定位、egui 的即时模式和 Tauri 的 Windows 渲染后端可分别查阅 [GPUI](https://gpui.rs/)、[egui 项目文档](https://github.com/emilk/egui#why-immediate-mode) 和 [Tauri WebView 说明](https://v2.tauri.app/reference/webview-versions/)。本项目没有构建等价的 egui 或 Tauri 客户端，不对三者给出未经实测的速度排名。

选择 Git CLI 是为了复用用户已有的工作树、引用、凭据、钩子和协议语义。代价是创建进程和解析输出。优先用聚合查询、只读任务取消、惰性加载和复用结果减少开销。只有可重复的测量确认某个只读操作仍受限时，才为同一接口引入其他实现。写操作继续交给 Git，避免额外维护一套索引和历史变更语义。

## 运行时数据流

1. `app/src/main.rs` 与 `instance.rs` 解析路径，按配置目录选择窗口。再次启动只传送路径。模态操作结束前不更换当前工作树。常规会话使用独立 JSON、文件锁和写入前版本比对。
2. `worker.rs` 在四个前台和两个后台工作线程中运行阻塞查询。Git 子进程启动与窗口构建可重叠。GPUI 的异步执行器还处理投影、对话框查询和局部后台工作。
3. `crates/git` 保存仓库根、Git 目录、公共目录和完整 HEAD。Git 查询分别使用机器可读输出、字节流或明确边界的原生对象读取。
4. `history.rs` 按页获得提交，`crates/graph` 维护拓扑和视口状态。初始预览最多 200 行，默认完整页 20,000 条。分页核对上一页边界，变化时重新读取。跨工作树复用提交前还比较作者、正文和引用装饰。
5. `crates/diff` 在原始补丁上存储行偏移，生成只读视图、语法、搜索与选择映射。工作区、暂存区、提交和区间的来源明确分离。图片与超限文件使用独立预览。
6. `crates/operations` 将可写意图转换为具体范围、对象和路径。要求预览的操作在确认时重新核对，写入后重读当前仓库并使相关工作树的数据失效。复杂操作有各自的失败与恢复策略。
7. `watch.rs` 合并原生文件事件，将私有状态、引用拓扑和完整刷新分开。非活动标签只标记过期。`cache.rs` 默认保留六个最近访问的标签数据，还会检查提交数、文件与行数、补丁原始字节等预算。预算约束保留数据，不能作为进程总内存上限。

## 交互与数据边界

- 标签栏按可用宽度创建控件。目录查找、标签位置、固定项、最近顺序和分组计数在内存中建立索引。快速切换已打开的标签只更新选中序号，空闲时合并保存。关闭窗口时立即保存最后选择。临时和只读窗口加载后分离持久化目标，二分定位这类独立保存路径也不会改写共享会话。
- Git 命令观察位于普通进程和传输进程的统一执行入口，状态按命令结束结果分类。历史窗口只取固定名称、时间、耗时和结果类别。完整输出留在发起操作的临时上下文中。见[操作记录](activity.md)。
- 图片切换标签时释放像素数据，回到前台按文件恢复查看状态。[本地 LFS 预览](image-diff.md)在解码前核对长度与内容 ID。大对象的字节页、文本检索和写入能力分别处理，详见[分页策略](paged-reader.md)。
- [归档](commit-archive.md)用临时裸仓库只读访问对象，以固定提交预生成 ZIP。预览和实际输出共用同一份字节。关闭窗口时等候正在保存的历史文件或 ZIP 返回最终状态。

## 状态和写入边界

- **工作树身份**由根目录、私有 Git 目录、公共目录和文件系统能提供的目录标识共同决定。允许 HEAD、分支和正常文件变化。已绑定目录换成另一个仓库时清除可写目标，仍保留原标签和草稿。已确认的根目录在新会话重新检查，不接受嵌套路径意外落入父仓库。
- **后台读取**沿用请求代次和进程取消。总览的两个工作线程共享六个运行和排队名额。优先队列只保留当前可见范围，完整检查用游标扫描目录。切换工作空间时旧请求不能把结果写到新列表。命令日志在同步工作段关联请求，线程回到队列前清除关联。
- **历史与详情**各自维护选择状态。对象 ID 绑定父子关系、筛选、共同祖先与比较方向。快速筛选造成的不可见端点与从未选择不同。缓存回收后保留查询和比较条件，避免用第一个可见行替换用户选定的对象。目录历史按路径组件筛选，文件快速定位与历史建议复用固定版本的受限目录。
- **文件预览**保留来源和索引状态。单文件与批量暂存分别在确认前复核。冲突编辑保存到内存，采用外部结果前先检查临时输出、原冲突阶段和当前索引。未跟踪文件移出要求明确选中文件行，同卷移动并保留恢复信息。
- **外部边界**包括终端、编辑器、三方合并工具、自定义动作和本机模型。用户需主动选择工具，动作按独立参数执行。模型只使用明确选择的本机端口，先展示输入，再确认请求。即使请求成功，也只有使用者采纳后才改变提交草稿。
- **本地发布**对照主构建、隔离基线和归档重建。正式验收包括默认跳过的性能夹具。普通程序与诊断程序分开，图形回读结果只属于相应的诊断程序。

## 评估与回退

- 性能回归应使用同一份样本、同一环境和准确的 EXE 哈希。窗口被发现、第一次提交列表、第一次 Diff、GPU 帧回读和滚轮消息返回各有不同含义。不要把其中任何一项当作全部交互延迟。
- 数据正确性以 Git 实际结果为准。断言包括 HEAD、索引对象、工作目录原始字节、关联工作树及引用变化。测试使用独立临时仓库，Git 传输仅用本地文件协议。本机模型测试另设只监听回环地址的模拟服务。
- 变更编译器、普通依赖和 GPUI 时，分别使用候选副本。失败可保留正式清单和锁文件，按已验证的版本再次构建。参考 [升级验证](upgrades.md) 和 [Windows 回归](windows-acceptance.md)。
