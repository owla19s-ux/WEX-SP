# WEX-SP 服务端

此仓用于开发和验证 WEX-SP 的 Rust 服务端。第一步是小型合成实验的计算对照，不代表正式服务已上线。

这里不存放个人数据、私人站点源码、旧项目压缩包、账号凭据或真实实验档案。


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
