# WEX-SP 独立实验平台

[Windows x64 免安装版说明](windows/README.txt) · 开发者在 Windows x64 安装 Rust、Python 3.12 和 PyInstaller 6.16.0 后执行 `python windows/build.py`，产物位于 `wex-server/target/portable/`。

[四项离线自检与断点复验](docs/research/queue.md#一条命令做离线自检) · [Linux 离线打包](docs/research/queue.md#个人电脑离线包) · [个人电脑前台运行](docs/research/queue.md#个人电脑前台运行) · [多清单队列](docs/research/queue.md#多清单队列) · [运行前资源预算](docs/research/queue.md#运行前资源预算) · [本地实验工作台](docs/research/queue.md#本地实验工作台)

仓库包含 Rust 计算引擎、管理服务、共享数据类型和公开合成网页。
正式站点、私人方案和真实实验数据不进入此仓库。

[元器件机制手册（49 条）](docs/research/component-mechanisms.md) · [基础机制对照实验](docs/research/basic-mechanisms.md)

| 目录 | 职责 |
| --- | --- |
| [wex-engine](wex-engine/) | 图计算、容量与时钟机制、批次参数校验、离线命令和计算回归 |
| [wex-protocol](wex-protocol/) | 任务回执、观察结果、检查点和增益干预的数据类型 |
| [wex-runtime](wex-runtime/) | 常驻引擎进程、批次队列、检查点、任务存储和归档 |
| [wex-server](wex-server/) | 回环 HTTP、合成页面和兼容命令行入口 |
| [wex-web](wex-web/) | 编译时嵌入服务端的合成页面和浏览器客户端 |

从仓库根目录构建，使用 Rust 1.89 或更新版本。工作区共用根目录 Cargo.lock。
默认产物目录保留在 wex-server/target，方便已有命令继续使用。

```sh
cargo build --locked -p wex-engine
echo '{"format":"clock-probe-v2","inputs":[[3,0.5,0],[0,0,0]]}' | wex-server/target/debug/wex-engine
cargo build --locked -p wex-runtime
cargo build --locked -p wex-sp-parity
cargo test --locked --workspace
```

离线程序从标准输入读取单个方案，向标准输出写出 JSON 报告后退出。
它不需要管理服务、网页、Node 或网络监听。Linux 后台运行可以只部署 wex-runtime，使用 graph-engine 命令。
需要管理页面时再启动 wex-sp-parity 的 serve-engine，或单独用 graph-web 直连。
旧的 wex-sp-parity 命令仍然有效，详见[独立运行指南](wex-server/INDEPENDENT.md)。网页文件修改后需要重新构建服务端。

## 本机 HTTP 验证（Linux，合成三格任务）

```sh
mkdir -m 700 -p ./wex-demo-store
cargo run --locked --manifest-path wex-server/Cargo.toml -- ./wex-demo-store serve 17870
```

另开终端：

```sh
base=http://127.0.0.1:17870/v1/tasks/sample
curl -sS -X PUT -H 'X-Wex-Local: 1' -H 'Content-Type: application/json' -d '{"seed":11}' "$base"
curl -sS "$base"
curl -sS -X POST -H 'X-Wex-Local: 1' "$base/run"
curl -sS "$base/result"
```

同一个任务 ID 和种子重复提交只返回现有任务；不同种子返回冲突（409）。只有显式 POST 才执行尚待运行的任务，读取状态和结果不会触发计算。只有存储层完成记录落盘才返回成功；出错时查同一个 ID，不盲目换新任务。上次中断的任务不会自动重跑。本原型只适合已有的合成三格实验，不支持长任务或上传实验文件。

HTTP 仅绑定 127.0.0.1，不支持自定义监听地址、网页跨域访问、局域网访问或远程部署。请勿通过代理、端口转发或隧道发布。自定义请求头不是身份认证，信任边界仅限本机。服务进程独占任务目录，运行时请通过 HTTP 检查，不要并行用 CLI 打开同一目录。以后接手机或好友时，要另行验证设备身份、项目权限和写操作权限。运行结果仍留在任务目录；个人库归档是另一项由用户选择、可重试的操作，并未在这里实现。


## 本机浏览器试页

启动同一服务后，在这台 Linux 机器的浏览器地址栏打开 `http://127.0.0.1:17870/demo`。输入编号和种子，点「提交」，刷新后页面按地址中的编号向服务端重新读取同一任务。执行仍须点「执行」；完成后可以刷新查看同一份结果。页面数据来自本机存储，不是模拟回执。

试页只使用独立的 `/demo/v1/` 同源入口。原 `/v1/` 仍拒绝浏览器请求，不新增 CORS 或远程访问。试页也不是权限管理或正式站点，不用于真实实验或个人数据。


## 手动归档合成任务（仅 Linux）

停止持有运行目录的服务进程后，在两个已有且彼此独立的本机目录间操作。归档不会重新运行任务、修改任务记录、自动同步，也不能当成检查点。下面以已完成的任务 `sample` 为例：

```sh
mkdir -m 700 -p ./wex-demo-vault ./wex-demo-restored
cargo run --locked --manifest-path wex-server/Cargo.toml -- ./wex-demo-vault archive ./wex-demo-store lab sample
cargo run --locked --manifest-path wex-server/Cargo.toml -- ./wex-demo-vault export 3-lab-sample > sample-report.json
cargo run --locked --manifest-path wex-server/Cargo.toml -- ./wex-demo-restored import < sample-report.json
cargo run --locked --manifest-path wex-server/Cargo.toml -- ./wex-demo-restored inspect 3-lab-sample
```

文件本身带格式与平台/引擎版本、明确的项目、任务 ID、运行时用的合成三格配置和结果。结果用十进制文本保存，避免导入导出时浮点舍入。重复保存同一内容返回同一 ID，内容冲突、无法写入、格式损坏或不支持的版本都不报成功。导入校验格式和字段一致性，不认证报告来源、不验证所有篡改，也不提供回放、续跑、跨设备同步或把同一笔档案挂到不同项目视图。


### 从试页手动归档（默认关闭）

需要试归档时，提前创建专用测试库目录，并显式传给本机服务。它必须与运行目录彼此独立，不能是同一目录、符号链接别名或彼此的子目录。

```sh
mkdir -m 700 -p ./wex-demo-store ./wex-demo-vault
cargo run --locked --manifest-path wex-server/Cargo.toml -- ./wex-demo-store serve 17870 ./wex-demo-vault
```

仅在这次启动下，`/demo` 已完成的任务会显示可用的归档按钮。填写项目编号后手动点击，界面会单独显示归档回执。保存失败时，原任务与结果保持已完成状态，按同一项目重试不会重跑实验；同一任务再点一次返回同一档案编号。服务运行时可以直接从试页归档，无须停止服务。没有增加查询或导出档案的 HTTP 路由；停止服务后仍可用现有 CLI 查阅测试库。不要把真实个人库目录用作本试验的目标。
