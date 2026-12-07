# 品牌素材

全部由 `python tools/gen-brand.py` 生成（图标 drawable、`icon.svg`、中英文海报 `poster.zh-CN.svg`、`poster.en.svg`）。
版式改 `poster.template.svg`，海报文字改脚本里的 `POSTER_TEXT`，像素、配色也改脚本。`*.png` 是导出结果，不手改。

导出 PNG（需要 Edge）：

```powershell
$edge = "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
foreach ($l in "zh-CN", "en") {
    & $edge --headless=new --hide-scrollbars --window-size=1800,2400 --screenshot="$PWD\design\brand\poster.$l.png" "file:///$PWD/design/brand/poster.$l.svg"
}
& $edge --headless=new --hide-scrollbars --window-size=1024,1024 --screenshot="$PWD\design\brand\icon.png" "file:///$PWD/design/brand/icon.svg"
```

## 海报里的界面截图

`shots/<语言>/*.png` 是测试机（adb `2bfef776`）上稳定版 App 的真实截图，英文的那套只把 App 的语言切成英文
（`cmd locale set-app-locales com.harnessgeek --locales en-US`，拍完 `--locales ""` 恢复）。
截图用 `adb exec-out screencap -p`，裁掉状态栏和底部导航条（原图 1264×2780，保留 y 110–2680），缩到 700 px 宽。
换截图时覆盖同名文件再运行脚本。截图里的对话内容会随海报公开，换图前先看一遍有没有私人信息。
