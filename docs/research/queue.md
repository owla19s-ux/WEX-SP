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
