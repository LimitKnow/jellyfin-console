# 参与贡献

提交问题时，请注明 Windows、WebView2、Jellyfin 和控制台版本并说明复现步骤。提交代码前，在 Windows 上运行以下检查。

```powershell
cargo fmt --all -- --check
cargo test --locked --target x86_64-pc-windows-msvc
```

涉及安装的改动需要重新生成安装包并检查安装、启动和卸载。请在提交前检查日志和截图是否含有账号、密码、令牌、个人路径或片库内容。
