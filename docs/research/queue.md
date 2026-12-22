# Linux 离线实验队列

## 个人电脑前台运行

在 [Linux 离线包](#个人电脑离线包) 根目录执行。使用独立、受信任的本地目录。以下四项样例无需另开终端或后台引擎。

```sh
bin="$PWD/wex-runtime"
run="$(mktemp -d "$HOME/wex-grid.XXXXXXXX")"
echo "$run"
"$bin" "$run" research-create grid < docs/research/grid.json
"$bin" "$run" research-local-step grid 128
"$bin" "$run" research-window grid 3
"$bin" "$run" research-local grid 128
"$bin" "$run" research-status grid
"$bin" "$run" research-verify grid full
"$bin" "$run" research-space
```

research-local-step 执行首个未归档批次后退出，样例第一批为三项。research-local 继续运行直到全部批次归档。可选的 128 表示保留 128 MiB 余量，规则见下文。前台命令持有引擎和任务存储锁，沿用原有快照、检查点与结果格式。每批顺序处理，归档前重新核对全部结果。

要在批次边界安全停下，使用 research-local-step。前台运行中 Ctrl+C 会同时停止计算。重启用原目录和 ID 再执行 research-local。已发布的结果不会重跑，运行中被中断的任务会标为 interrupted，检查点续算仍需另用新 ID。先查汇总里的 failed 和 interrupted。finished 只表示全部批次已归档。

前台模式不写管理服务通知。请勿与管理服务或独立 graph-engine 混用目录。已有 .graph-outbox 或 .graph-received 的目录会被拒绝，请继续用原有双进程方式。若需用 graph-recover 续算，先结束前台批次，随后按下文启动独立引擎，之后该目录沿用双进程方式。不要删除通知目录。

research-window 按从零开始的全局序号定位单个批次。示例中的 3 指向第 4 项，首次查询时尚未提交，batch 为 null。该命令只读，最多核对一批的 64 项。它不检查其他批次，也不能证明全局完成。需要完整核对时运行 research-status。

## 分段运行与进度

沿用上面的前台运行目录。对较长的清单，可以一次执行多个批次后退出。以下示例中的 128 是磁盘余量，2 是本次最多处理的批数。可省略余量，若指定则放在选项前。

```sh
"$bin" "$run" research-local grid 128 --batches 2 --progress
"$bin" "$run" research-status grid
```

--batches 接受正整数。启动时已归档的历史批次不计入本次限额，接手并完成的活动批次计入。达到限额后不提交下一批。重复原命令继续，直到 finished 为 true。每次启动仍会核对历史。连续处理多批只需在启动时核对一次已有历史。research-local-step 等价于只处理一批，也支持 --progress。

--progress 在每次新归档后向标准错误输出一行 JSON。batch_id 为刚结束的批次，batches_now 为本次累计批数，其余计数含历史批次。标准输出仍为最终汇总。已完成的清单再次启动没有新增进度行。出错时标准错误还可能包含文字诊断，请检查退出状态。进度行只用于观察，重启仍以引擎记录为准。

## 独立引擎与双进程运行

从仓库根目录运行。需 Rust 1.89 或更新版本，依赖事先缓存。为每个实验使用独立、受信任的本地目录。先跑合成样例。

```sh
cargo build --locked --offline -p wex-runtime
bin="$PWD/wex-server/target/debug/wex-runtime"
run="$(mktemp -d)"
echo "$run"  # 保存目录路径，重启沿用
"$bin" "$run" research-create demo < docs/research/sweep65.json
"$bin" "$run" graph-engine &
worker=$!
"$bin" "$run" research-run demo
"$bin" "$run" research-status demo
"$bin" "$run" graph-batch-status demo-64
"$bin" "$run" graph-result demo-64-01
kill "$worker"
```

建队只保存不可变清单。同 ID 再建会核对内容。单次 research-step 只提交或核对首个未完成批次，可在引擎启动前使用。research-run 会等待引擎，按序提交直到全部批次归档。Ctrl+C 停止前台提交，已提交的一批仍会继续。等当前批次 finished 后再停止引擎可避免中断。重启时沿用原目录和 ID，启动一个 graph-engine 并重复 research-run。不要删除目录里的任何记录。

finished 表示所有批次已归档。检查 failed、interrupted 与 completed。引擎异常停止后重新启动以归档中断项。全部归档后，有检查点的中断项可显式续算，使用全新 ID 并保存原任务关联回执，例如

```sh
"$bin" "$run" graph-recover demo-0-02 retry1 >> "$run/recovery.log"
"$bin" "$run" graph-result retry1  # 等引擎完成后读取
```

续算结果单列，原汇总保留中断项。回执文件由调用方保存，若回执丢失先查新 ID。不要在实验中途编辑增益。

## 清单与预算

random-v1 使用 input-graph-v1 随机输入模板。按 amounts 数组顺序遍历，每个幅度内种子从 seed 连续递增 seeds 次。seed-fastest 是唯一支持的顺序。budget 是组合数硬上限。全局序号 i 从 0 开始，批次起点 b = i - i % batch_size，批次 ID 为 demo-b，任务后缀为 i - b + 1 的两位十进制。样例第 64 项和第 65 项分别是 demo-0-64 和 demo-64-01。

清单输入最多 256 KiB。建队校验组合、种子、预算与首批，后续逐批验证 1–64 项、256 KiB 请求及 1 MiB 展开上限。后批超限时保留已完成记录，减小 batch_size 并换新目录和 ID 重建。查询与重启逐批核对历史，开销随历史增长。仅检测意外损坏。

用相同轮数和观察点做小样本。记录运行秒数 T、目录字节增量 D 和峰值常驻内存。65 项吞吐为 65/T，每项约 D/65 字节。N 项初估耗时 N×T/65，磁盘 N×D/65，另留文件系统块、检查点及重启扫描余量。小样本含轮询和启动成本，不保证万级性能。

## 参数组合与只读导出

在上文的 bin 已设置后，用独立目录运行四项合成样例。

```sh
run="$(mktemp -d)"
"$bin" "$run" research-create grid < docs/research/grid.json
"$bin" "$run" graph-engine &
worker=$!
"$bin" "$run" research-run grid
kill "$worker"
"$bin" "$run" research-export grid > "$run/all.jsonl.tmp" &&
  mv "$run/all.jsonl.tmp" "$run/all.jsonl"
"$bin" "$run" research-export grid completed
```

grid-v1 按 parameter_sets 的顺序取完整参数组，每组依次遍历 amounts。order 固定为 amount-fastest。组合数为两个数组长度的乘积。每组给出全体节点的 gains、retain 和 threshold。模板支持 fixed-pulse-v2 或 input-graph-v1，保留模板中的输入设置。无需 seed 和 seeds，随机种子扫描仍用 random-v1。建队时逐组调用引擎校验，不执行计算。大小限制仍逐批检查。

research-export 也支持旧清单。可选一个状态 completed、failed 或 interrupted，省略则输出全部。每行一个 JSON 对象，按全局序号递增，保留原序号 index、任务 id、状态、快照与增益编辑。成功项含轮数、削顶次数、每个观察点全轮次的最小值、最大值、算术平均和末值，其他项含原因。完整序列用 graph-result 按任务 ID 读取。统计不判定任何机制。

导出按批核对，未归档或记录损坏时以非零状态退出，可能已输出前面批次。仅在命令成功后使用文件。重复导出请换新文件名以保留已有导出。

## 数值筛选与逐轮比对

沿用上面的 grid 目录，引擎可以保持关闭。两个命令都只读。以仓库根目录为工作目录，先提取候选，再比对指定的两条结果。

```sh
"$bin" "$run" research-select grid < docs/research/select.json > "$run/candidates.jsonl.tmp" &&
  mv -n "$run/candidates.jsonl.tmp" "$run/candidates.jsonl"
"$bin" "$run" graph-compare grid-0-01 grid-3-01 0
```

请使用新的输出路径。仅使用成功退出后的完整文件。筛选沿用 research-export 的逐批核对和输出格式，保留原始序号和任务 ID。只选 completed 项，空输出且退出成功表示没有匹配项。示例应选出序号 2 和 3。可用 graph-result 加命中的任务 ID 读取全序列。

筛选文件最多 256 KiB。all 中的 1 至 64 个条件必须同时满足。cell 必须在模板观察点中。metric 支持 minimum、maximum、mean、last。lower 和 upper 是包含两端的有限数值区间。可选 max_clipped 限制整张图在所有轮次的削顶总次数。筛选不对命中项作机制判断。

graph-compare 在同一目录中读取两个已完成任务，按观察点名称对齐，要求轮数和观察点集合相同。末尾参数为非负绝对容差。每个观察点列出最大绝对差 max_abs_delta、首个超差轮次 first_difference（从 1 开始，无则为 null）及超差轮数 differing_rounds。示例中最大差为 3，首轮超差。差值等于容差时视为通过。命令成功表示已完成比对，脚本应读取 within_tolerance 判断全部信号是否在容差内。削顶次数按左右顺序单列，不参与判定。相同信号不代表快照或内部状态相同。

## 跨目录批量对照与候选复验

沿用上面的 grid 目录和成功导出的 candidates.jsonl。回放直接调用本地计算内核，不需要启动 graph-engine。单个候选也可以用只有一行的文件。

```sh
"$bin" "$run" research-replay grid < "$run/candidates.jsonl"
```

输入为 research-select 或 research-export completed 的原始 JSONL，至少一行，每行含换行最多 4 MiB。允许跳号，序号必须严格递增。程序按序号核对清单、归档批次和原任务，逐行核对快照、编辑历史和统计值，再从第一轮重算。要保留原目录，单独的候选文件不足以验证原始逐轮结果。

标准输出每行给出 index、id、verified 和逐观察点差异。verified 要求整个报告一致，含削顶次数。数值不一致时继续检查其余候选，最后以非零状态退出。标准错误输出 checked 和 mismatches。输入无效或原始记录不完整时立即报错，之前输出可能不完整。请将 checked 与计划复验的候选数核对，程序无法判断是否漏传了某一行。

以下用同一份四项合成清单在第二个独立目录中建立对照组。

```sh
other="$(mktemp -d)"
"$bin" "$other" research-create control < docs/research/grid.json
"$bin" "$other" graph-engine &
worker=$!
"$bin" "$other" research-run control
kill "$worker"
"$bin" "$run" research-compare grid "$other" control 0
```

research-compare 按全局序号配对，允许不同批次大小。两边项数必须相同，每对必须已完成且观察点集合和轮数一致。自行确认两份清单的枚举顺序有可比性。程序不会按参数重新排序。标准输出逐项列出两边 ID、快照是否相同 same_snapshot、编辑记录是否相同 same_edits 以及 graph-compare 的信号差异。标准错误汇总 compared 和超差项数 outside_tolerance。存在信号差异仍可成功完成比对，超差统计只针对信号。遇到无法配对的记录以非零状态退出，不应把部分输出当作完整结果。

两个命令只读原实验目录，每侧仅缓存当前批次的核对结果，不会自动提交任务或保存进度。大规模运行和性能验证由用户安排。

## 一条命令做离线自检

在 Linux 仓库根目录执行 `bash docs/research/check-offline.sh`。需要 Bash、GNU timeout、Rust 1.89 以上及已缓存的依赖。脚本默认离线构建，也可将 WEX_RUNTIME 指向此次构建的可执行文件。仅在新临时目录运行四个合成方案，前台运行限时 30 秒，筛出两项并检查回放和断点恢复。目录路径会打印出来，脚本不会清理数据。

## 按清单恢复复验

以下沿用 grid 样例。无需启动引擎。每个会话名在运行目录内唯一，使用 1 至 40 个小写字母、数字、下划线或连字符。

```sh
"$bin" "$run" research-verify grid full 1
"$bin" "$run" research-verify-status grid full
"$bin" "$run" research-verify grid full
"$bin" "$run" research-verify-selected grid subset 3 < docs/research/select.json
"$bin" "$run" research-verify-selected grid subset < docs/research/select.json
```

会话名后可用正整数限制本次新增扫描的方案数，包含未命中项。省略时扫描到清单末尾。按 Ctrl+C 停止，重新执行同一命令继续。默认每处理一项原子保存一次，尚未落盘的最后一项可能重新执行。同一会话仅允许一个写入者。状态查询读取最近的断点，不复核源数据。

- scanned 是已扫描的前缀长度，verified 是累计通过逐轮复验的项数，replayed_now 是本次重算项数。finished 为 true 表示已扫描到末尾。全量模式应有 verified 等于 total。筛选模式允许零命中。
- 全量模式核对每条原始报告。筛选模式直接对原始清单重新应用 research-select 条件，无需候选文件，仅重算命中项。两种模式都要求扫描到的批次已归档、任务已完成。遇到缺项、失败、中断、复验不符或损坏时停止，保留上一有效进度。
- 复验在原目录另写 .research-verify-会话名.json、同名前缀的锁文件和临时文件。原计划、任务和批次保持不变。重启逐项读取已扫描记录，包括未命中项，核对累计校验值后跳过这些项的计算。已完成的会话再次执行也会复核记录。开销随历史长度增长。
- 校验值用于发现意外变化，不提供防篡改保证。请使用可信目录，保留原始记录和筛选条件。修改条件、升级计算内核或需要全新重算时请换会话名。断点或历史异常时先检查原数据，程序不会自动清除断点。

### 减少断点写入次数

```sh
"$bin" "$run" research-verify grid grouped --checkpoint-every 16 --progress
"$bin" "$run" research-verify-selected grid filtered 3 --checkpoint-every 2 --progress < docs/research/select.json
```

--checkpoint-every 取 1 至 64，默认 1。间隔按本次扫描项数计算，包含未命中项。遇到扫描上限或正常结束时，最后不足一组也会保存。65 项以 16 为间隔，一次完整复验保存 5 次。较大的间隔减少文件同步次数，但意外停止或写入失败后最多需重新处理一个间隔。复验报错时不会越过出错项。可在续跑时调整间隔，不能换筛选条件。

--progress 每次成功保存后向标准错误输出一行与最终汇总同格式的 JSON。research-verify-status 读取最近成功保存的位置。若尚未保存过一次，则没有可查询的断点。已完成会话再启动时会核对历史，不重复写断点。

## 个人电脑离线包

构建机需有缓存好的依赖、Rust 1.89 或更新版本和 GNU coreutils。在仓库根目录运行，目标目录必须尚不存在。

```sh
bash docs/research/package-offline.sh "$HOME/wex-offline"
cd "$HOME/wex-offline"
bash check.sh
```

默认离线构建 release 版。如果设置了 WEX_RUNTIME，打包脚本将直接复制指定的可执行文件。整个目录可以移到同架构、系统库兼容的 Linux 电脑。目标机需要 Bash 和 GNU coreutils，无需 Cargo。先在目标机执行 bash check.sh。只包含运行程序、合成清单、自检和说明，不复制用户实验目录。使用本指南其他命令时，在离线包根目录设置 `bin="$PWD/wex-runtime"`，跳过 cargo build。请将实验保存在独立的持久目录，避免重启清理临时目录。

## 磁盘余量与恢复

```sh
"$bin" "$run" research-space
"$bin" "$run" research-run demo 1024
```

估算长跑磁盘成本时优先使用 research-space 的 runtime_allocated_bytes 增量，包含顶层普通文件和 .graph-outbox、.graph-received 中的通知文件。runtime_logical_bytes 为相同范围的文件长度总和。notice_files 和 notice_allocated_bytes 单列通知文件数及其分配空间。logical_bytes 与 allocated_bytes 只统计顶层普通文件。available_bytes 为 GNU df 报告的可用字节。

统计包括目录内其他实验、临时文件及导出，不遍历其他子目录，不跟随符号链接，不含目录自身及文件系统元数据。硬链接按文件名分别计入。运行中查询是近似快照，通知移动时可能漏计，建议停机后再测量。

research-local、research-local-step、research-run 和 research-step 末尾可加正整数，单位 MiB。示例希望留出 1024 MiB。每次新提交前检查可用空间，另为每项结果以及批次清单、引擎槽和临时写入各预留 4 MiB 的估算额度。64 项批次在示例中需要至少 1292 MiB。余量不足或读取失败会停止新提交，释放空间后重复原命令。已提交批次照常运行，已完成记录仍能查询。省略参数时沿用原有行为。该检查只在本次命令中有效，不锁定空间，不覆盖并发写入、配额、inode 耗尽或后续导出。请为其他写入留出余量。工具不会自动删除实验数据。

## 多清单队列

在 Linux 离线包根目录运行以下示例。使用新的独立目录，不启动后台引擎。样例有两个计划、八项任务、六个批次。

```sh
bin="$PWD/wex-runtime"
run="$(mktemp -d "$HOME/wex-queue.XXXXXXXX")"
echo "$run"
"$bin" "$run" research-create grid < docs/research/grid.json
"$bin" "$run" research-create edges < docs/research/edges.json
"$bin" "$run" research-queue-create demo < docs/research/queue.json
"$bin" "$run" research-queue-run demo 128 --batches 3 --progress
"$bin" "$run" research-queue-status demo
"$bin" "$run" research-queue-run demo 128 --progress
"$bin" "$run" research-verify edges check
```

queue.json 的 plans 按执行顺序列出同一目录中不同的清单 ID，budget 是全部计划合计的任务数上限。队列输入最多 256 KiB。建队和运行前检查所有清单、组合数、总预算及整数溢出。队列文件 .research-queue-demo.json 绑定原始清单内容及顺序。重复建队须完全一致。调整顺序请使用新队列 ID。相同计划 ID 复用已有结果，独立重复实验请换计划 ID 或目录。

队列使用前台独占引擎，沿用 research-local 的磁盘余量检查。--batches 限制这次调用跨所有计划新处理的批次数，计划切换不重置额度。进度行按计划报告，batches_now 在切换计划时重新计数。示例前三批完成 grid 的四项和 edges 的第一项。重复运行可接续剩余三项。查询返回 plans 各自的进度和整体计数。筛选、导出、比对及复验仍按单独的计划 ID 执行。

队列只保存定义，运行状态取自引擎记录。计划失败或中断时，在批次边界阻止继续提交，运行命令返回非零，查看 blocked 和每个计划的 failed、interrupted。已提交的一批仍按原有规则处理。显式续算会保留原失败记录，不会自动解除阻塞。核对原因后可用新计划 ID 重跑，或新建只包含剩余计划的队列。不要删除旧记录。磁盘不足时释放空间再执行原命令。请勿同时用其他命令向队列目录提交任务。

## 固定节点下的连线组合

edges-v1 将 base.edges 视为有序候选边，固定节点、方向、权重和观察点。每条候选边只有保留或移除两种情况。先验证完整候选图，拒绝重复边或无效节点。候选边数 E 为 1 至 63，组合数为 2 的 E 次方乘 amounts 长度，仍受清单和队列预算限制。组合数量增长很快，请从小样例开始。

order 使用 mask-fastest。每个输入幅度下，掩码从 0 开始递增，最低位对应第一条边。样例依次为无边、仅第一条、仅第二条、两条都在。按全局序号生成当前图。现有引擎的单批共享同一模板，因此这个版本要求 batch_size 为 1。每个结构会生成独立批次文件，规划磁盘时需计入。样例仅验证生成和复验流程，不作机制判断。

## 运行前资源预算

单计划用 research-estimate，整队用 research-queue-estimate。两者只读清单，不执行、提交或生成全部方案。以下例子在 Linux 离线包根目录运行。中间的 research-local-step 会实际执行第一批，结果可由后续 research-local 接续。

```sh
bin="$PWD/wex-runtime"
run="$(mktemp -d "$HOME/wex-budget.XXXXXXXX")"
"$bin" "$run" research-create packed < docs/research/edges-packed.json
"$bin" "$run" research-estimate packed
"$bin" "$run" research-local-step packed 128 --progress 2> "$run/first.jsonl" &&
  "$bin" "$run" research-estimate packed --from-progress < "$run/first.jsonl"
```

- cases、batches、rounds 和 observed_values 分别是全计划的任务数、批次数、累计轮数和观察点采样值个数。对已部分运行的清单，仍按从头执行计算。超出整数范围时明确报错。
- available_bytes 取当前文件系统的可用空间。disk_allowance_bytes 按每份结果和每份批次清单各 4 MiB 计算保守规划额度，working_allowance_bytes 另计任务槽和临时文件共 8 MiB。额度通常远高于实际用量，不锁定空间。运行时仍建议指定磁盘余量。
- estimated_seconds 和 estimated_allocated_bytes 默认是 null。加 --from-progress 后，读入成功前台运行的进度行，按实测每项用时、每项结果分配空间和每批清单分配空间分别线性外推。耗时包含批次生成、可选磁盘检查、执行和归档核对。未计入进程启动、历史扫描、复验、其他文件和文件系统元数据。内存峰值需另行实测。
- 样本只用相同计划 ID 和清单内容的新批次。请使用新的日志路径，保留原始进度行。日志上限 4 MiB。重复批次、无效数据、混入诊断文字、接续未完成批次等产生的空测量值会被拒绝。使用同一台电脑、同一文件系统和相同运行参数。第一批可能比后续结构更稀疏，小样本只适合粗估。

多清单示例中可在首次执行前运行 `"$bin" "$run" research-queue-estimate demo`。将 research-queue-run 的 --progress 标准错误保存为 JSONL，再以 --from-progress 读入。每份计划须至少有一个样本才会给出全队列的时间和空间外推。缺少样本时可查看 plans 中已测的部分。

## 结构合批

[edges-packed.json](edges-packed.json) 使用 edges-v2。它与 edges-v1 的全局序号、掩码顺序和快照语义一致，支持 batch_size 取 1 至 64。每批只传一个候选图和各项的掩码、幅度。批次输入仍限 256 KiB，展开快照合计最多 1 MiB，后续批次会单独验证。原 graph-batch 命令仍拒绝 mask 字段。

四项样例的 batch_size 为 3，分成 3+1 两批，保留四份独立结果。已有 edges-v1 计划保持单项成批。更换生成器或批次大小时使用新的计划 ID，比对时按全局序号对齐。

## 受限布局枚举

layout.json 演示 layout-v1。base.nodes 依次列出矩形内所有位置的唯一名称，按从上到下、每行从左到右排列。columns 为正整数，格子总数必须是其整数倍且最多 32。输入点和观察点始终保留，min_nodes、max_nodes 包括这些固定点。仅支持 fixed-pulse-v1，模板 edges 必须为空。

按 amounts 的顺序，对每个幅度从少到多枚举格子数，同一数量下按可选位置索引的字典序排列。已选位置上下左右相邻时自动生成双向单位权重边，允许断开。2×2 样例按 ad、abd、acd、abcd 排列。仅生成当前批次，包含协议包装的输入总量仍限 256 KiB，展开总量限 1 MiB。位置数较大时请减小 batch_size 并先估算预算。

## 独立目录多核调度

在 Linux 离线包根目录运行。两个目录各四项合成任务。每个目录单独保存清单、引擎锁、结果和恢复记录。

```sh
bin="$PWD/wex-runtime"
pool="$(mktemp -d "$HOME/wex-pool.XXXXXXXX")"
mkdir "$pool/left" "$pool/right"
"$bin" "$pool/left" research-create layout < docs/research/layout.json
"$bin" "$pool/right" research-create packed < docs/research/edges-packed.json
"$bin" "$pool" research-pool 2 128 < docs/research/pool.json
```

research-pool 第一个参数是并发上限 1 至 8，第二个可选参数是磁盘余量 MiB。启用余量检查时还为其他每个并发任务各留一批最大额度。pool.json 中 jobs 的 directory 必须是直属、非符号链接、互不重复的目录名，和 plan 均使用计划 ID 字符集。budget 限制合计任务数。输入文档最多 256 KiB。

按输入顺序分组，每组先取得所有引擎锁再并行运行。组内计划各自串行，输出按输入顺序。若某计划出错，同组其他任务可继续完成，后续组不会启动。用各目录的 research-status 定位，确认原因后沿用原清单和目录再运行。重复运行复用已发布结果。不要把同一个实验拆成多个副本来推断加速比。线程数不保证实际可用核心数，内存和磁盘写入开销会随并发上升。

## 归档读取

导出、筛选、比对和复验按批验证归档清单，再核对读取的任务 ID、快照、引擎版本和终态。逐项读取时不会再次扫描同一批次的全部报告。稀疏候选回放只验证选中记录，全量检查请用 research-verify。恢复仍核对已保存前缀，不跳过历史完整性检查。

## 本地实验工作台

可选中文管理页需要 Python 3.9 或更新版本，只使用标准库。进入 Linux 离线包根目录，首次体验可用以下独立目录。

```sh
run="$(mktemp -d "$HOME/wex-desk.XXXXXXXX")"
echo "$run"
python3 docs/research/desk.py "$run"
```

在同一电脑的浏览器打开终端打印的完整地址，保留井号后的会话凭据，不要分享。服务仅绑定 127.0.0.1 的随机端口。目录由启动命令固定，不允许网页切换路径。也可直接指定已有的受信任离线运行目录。源码方式需先构建 debug 版 wex-runtime 或设置 WEX_RUNTIME 的绝对路径。

空目录可以创建四项布局样例。也可导入 JSON 文件，先创建各个计划，再按相同 ID 导入队列。导入不会运行计算。选中计划或队列后可查看预算、设置磁盘余量和每次执行批数（默认 1，最多 64）。点击开始运行后每次仅执行这次指定的额度，运行期间自动查询状态。运行结束后再次点击继续。若出现失败或中断，请先在终端核对记录。

关闭网页不会停止正在运行的命令。等本次批次结束后在终端按 Ctrl+C 关闭管理服务。下一次启动请使用新的完整地址。复验、导出和多目录并行目前使用命令行。
