"""RetroVid 图标 v2：明亮 App Store 蓝 + 放大白色双屏（3DS 双屏感）"""
from PIL import Image, ImageDraw, ImageFilter
import math

def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3))

def squircle_mask(size, radius_ratio=0.2237):
    """macOS 风格 squircle 蒙版（连续曲率近似）"""
    mask = Image.new('L', (size, size), 0)
    d = ImageDraw.Draw(mask)
    r = int(size * radius_ratio)
    d.rounded_rectangle([0, 0, size - 1, size - 1], radius=r, fill=255)
    return mask

def make_icon(size=1024):
    S = 4  # 超采样
    W = size * S
    img = Image.new('RGB', (W, W), (0, 0, 0))

    # ——— 明亮蓝渐变（App Store 风：上浅亮蓝 → 下饱和蓝）对角偏移 ———
    top = (64, 160, 255)    # 亮天蓝
    bottom = (20, 90, 240)  # 饱和蓝
    grad = Image.new('RGB', (W, W))
    gd = ImageDraw.Draw(grad)
    for y in range(W):
        t = y / W
        # 轻微对角偏移：左侧略亮
        row_color = lerp(top, bottom, t)
        gd.line([(0, y), (W, y)], fill=row_color)
    # 径向高光（左上半透明提亮）
    highlight = Image.new('L', (W, W), 0)
    hd = ImageDraw.Draw(highlight)
    hd.ellipse([-W * 0.35, -W * 0.45, W * 0.75, W * 0.55], fill=70)
    highlight = highlight.filter(ImageFilter.GaussianBlur(W * 0.12))
    white = Image.new('RGB', (W, W), (255, 255, 255))
    grad = Image.composite(Image.blend(grad, white, 0.25), grad, highlight)

    # squircle 裁剪
    mask = squircle_mask(W)
    img.paste(grad, (0, 0), mask)

    # ——— 双屏母题（放大版——占图标主体）———
    d = ImageDraw.Draw(img, 'RGBA')
    cx, cy = W / 2, W / 2
    # 整体几何参数（相比 v1 放大 ~30%）
    top_w, top_h = W * 0.62, W * 0.30   # 上屏：宽屏
    bot_w, bot_h = W * 0.50, W * 0.22   # 下屏：较窄小
    gap = W * 0.045                      # 双屏间距
    total_h = top_h + gap + bot_h
    y0 = cy - total_h / 2

    def screen(x, y, w, h, r, alpha=255):
        # 白色半透屏体+内缩深色线框屏面
        d.rounded_rectangle([x, y, x + w, y + h], radius=r, fill=(255, 255, 255, alpha))
        inset = W * 0.012
        d.rounded_rectangle([x + inset, y + inset, x + w - inset, y + h - inset],
                            radius=max(1, r - inset), outline=(30, 80, 200, 120), width=max(2, int(W * 0.004)))

    # 上屏
    tx = cx - top_w / 2
    screen(tx, y0, top_w, top_h, W * 0.028)
    # 上屏中央播放三角（蓝色，3DS 视频含义）
    tri_w, tri_h = top_h * 0.52, top_h * 0.58
    tcx, tcy = cx, y0 + top_h / 2
    d.polygon([
        (tcx - tri_w * 0.32, tcy - tri_h / 2),
        (tcx - tri_w * 0.32, tcy + tri_h / 2),
        (tcx + tri_w * 0.68, tcy),
    ], fill=(25, 95, 230, 235))
    # 下屏
    bx = cx - bot_w / 2
    screen(bx, y0 + top_h + gap, bot_w, bot_h, W * 0.024)
    # 下屏两条内容线（模拟界面）
    line_y = y0 + top_h + gap + bot_h / 2
    lw = bot_w * 0.56
    d.line([(cx - lw / 2, line_y), (cx + lw / 2, line_y)], fill=(25, 95, 230, 200), width=max(2, int(W * 0.008)))

    # 缩回目标尺寸（高质量抗锯齿）
    img = img.resize((size, size), Image.LANCZOS)
    return img

def build_iconset(png_path, out_icns):
    """1024 主图 → iconset 全尺寸 → iconutil 编译 icns（macOS）"""
    import subprocess, os, shutil
    base = Image.open(png_path)
    d = '/tmp/retrovid-iconbuild.iconset'
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    for size, scale in [(16,1),(16,2),(32,1),(32,2),(128,1),(128,2),(256,1),(256,2),(512,1),(512,2)]:
        px = size * scale
        suffix = '' if scale == 1 else '@2x'
        base.resize((px, px), Image.LANCZOS).save(f'{d}/icon_{size}x{size}{suffix}.png')
    subprocess.run(['iconutil', '-c', 'icns', d, '-o', out_icns], check=True)
    print(f'icns: {out_icns}')


if __name__ == '__main__':
    import sys
    icon = make_icon(1024)
    # 透明背景合成：squircle 外透明
    final = Image.new('RGBA', (1024, 1024), (0, 0, 0, 0))
    mask_small = squircle_mask(1024)
    final.paste(icon.convert('RGBA'), (0, 0), mask_small)
    final.save('/tmp/icondesign/icon_v2.png')
    # 预览：深色+浅色背景
    for name, bg in [('dark', (30, 30, 34)), ('light', (240, 240, 244))]:
        canvas = Image.new('RGB', (1160, 560), bg)
        canvas.paste(final.resize((480, 480), Image.LANCZOS), (60, 40), final.resize((480, 480), Image.LANCZOS))
        canvas.paste(final.resize((128, 128), Image.LANCZOS), (620, 100), final.resize((128, 128), Image.LANCZOS))
        canvas.paste(final.resize((64, 64), Image.LANCZOS), (620, 280), final.resize((64, 64), Image.LANCZOS))
        canvas.save(f'/tmp/icondesign/preview_{name}.png')
    print('icon v2 generated')
    # 直接编译 icns（默认输出到仓库 assets/）
    out = sys.argv[1] if len(sys.argv) > 1 else 'assets/icon.icns'
    build_iconset('/tmp/icondesign/icon_v2.png', out)
    # 同步产出 eframe with_icon 用 256px PNG（带 alpha squircle——运行态系统不再套蒙版）
    final.resize((256, 256), Image.LANCZOS).save('assets/icon.png')
    print('assets/icon.png (256, eframe with_icon 用)')
