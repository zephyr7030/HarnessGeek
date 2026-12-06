# 品牌素材

全部由 `python tools/gen-brand.py` 生成（图标 drawable、`icon.svg`、`poster.svg`）；文案和版式改 `poster.template.svg`，
像素、配色改脚本。`*.png` 是导出结果，不手改。

导出 PNG（需要 Edge）：

```powershell
$edge = "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
& $edge --headless=new --hide-scrollbars --window-size=1800,2400 --screenshot="$PWD\design\brand\poster.png" "file:///$PWD/design/brand/poster.svg"
& $edge --headless=new --hide-scrollbars --window-size=1024,1024 --screenshot="$PWD\design\brand\icon.png" "file:///$PWD/design/brand/icon.svg"
```

## 海报里的界面截图

`shots/*.png` 是测试机（adb `2bfef776`）上 App 的真实截图：`adb exec-out screencap -p`，裁掉状态栏和底部导航条
（原图 1264×2780，保留 y 110–2680），缩到 700 px 宽。换截图时覆盖同名文件再运行脚本。
截图里的对话内容会随海报公开，换图前先看一遍有没有私人信息。
