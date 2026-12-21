# Linux 离线实验队列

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
