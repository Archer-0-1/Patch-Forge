"""Generate PatchForge v1.0 crisp multi-resolution PNG and ICO assets."""
from pathlib import Path
import math
from PIL import Image, ImageDraw, ImageChops, ImageFilter

SIZE = 1024
OUT_DIR = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"


def lerp_color(c1: tuple[int, int, int, int], c2: tuple[int, int, int, int], t: float) -> tuple[int, int, int, int]:
    return tuple(int(round(c1[i] + (c2[i] - c1[i]) * t)) for i in range(4))


def draw_squircle_mask(size: int, margin: int, radius: int) -> Image.Image:
    mask = Image.new("L", (size, size), 0)
    draw = ImageDraw.Draw(mask)
    draw.rounded_rectangle(
        [margin, margin, size - margin - 1, size - margin - 1],
        radius=radius,
        fill=255,
    )
    return mask


def render_icon() -> Image.Image:
    canvas = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    margin = 48
    radius = 224
    inner_box = [margin, margin, SIZE - margin - 1, SIZE - margin - 1]

    # Base forged obsidian vertical gradient
    bg = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    bg_draw = ImageDraw.Draw(bg)
    top_col = (22, 30, 42, 255)
    bot_col = (11, 15, 22, 255)
    for y in range(margin, SIZE - margin):
        t = (y - margin) / max(1, (SIZE - 2 * margin - 1))
        col = lerp_color(top_col, bot_col, t)
        bg_draw.line([(margin, y), (SIZE - margin, y)], fill=col)

    # Subtle top-center ambient emerald forge sheen inside background
    sheen = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    sheen_draw = ImageDraw.Draw(sheen)
    sheen_draw.ellipse([180, 40, 844, 520], fill=(16, 185, 129, 34))
    sheen_draw.ellipse([260, 540, 860, 960], fill=(56, 189, 248, 22))
    sheen = sheen.filter(ImageFilter.GaussianBlur(70))
    bg = Image.alpha_composite(bg, sheen)

    # Mask background strictly to squircle
    outer_mask = draw_squircle_mask(SIZE, margin, radius)
    bg.putalpha(ImageChops.multiply(bg.getchannel("A"), outer_mask))
    canvas = Image.alpha_composite(canvas, bg)

    # Crisp dark-metallic outer rim & subtle top specular bevel
    rim = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    rim_draw = ImageDraw.Draw(rim)
    rim_draw.rounded_rectangle(inner_box, radius=radius, outline=(62, 76, 94, 210), width=14)
    rim_draw.rounded_rectangle(
        [margin + 8, margin + 8, SIZE - margin - 9, SIZE - margin - 9],
        radius=radius - 8,
        outline=(255, 255, 255, 28),
        width=4,
    )
    canvas = Image.alpha_composite(canvas, rim)

    # Central emblem: 3 shifted data-extent bars (left-to-right disk extents)
    # Deliberately bold geometry so it remains crisp at 16x16 and 32x32.
    extents_layer = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ext_draw = ImageDraw.Draw(extents_layer)

    bars = [
        # (y_center, height, x_left, x_right, color_left, color_right)
        (332, 92, 184, 772, (48, 72, 96, 235), (56, 189, 248, 245)),
        (512, 92, 236, 840, (34, 130, 178, 245), (56, 189, 248, 255)),
        (692, 92, 184, 744, (48, 72, 96, 235), (56, 189, 248, 245)),
    ]

    for yc, h, xl, xr, c_l, c_r in bars:
        y0 = yc - h // 2
        y1 = yc + h // 2
        bar_img = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
        bd = ImageDraw.Draw(bar_img)
        for x in range(xl, xr + 1):
            t = (x - xl) / max(1, xr - xl)
            bd.line([(x, y0), (x, y1)], fill=lerp_color(c_l, c_r, t))
        bar_mask = Image.new("L", (SIZE, SIZE), 0)
        ImageDraw.Draw(bar_mask).rounded_rectangle([xl, y0, xr, y1], radius=32, fill=255)
        bar_img.putalpha(ImageChops.multiply(bar_img.getchannel("A"), bar_mask))
        # Add subtle bright top border line on each extent bar
        extents_layer = Image.alpha_composite(extents_layer, bar_img)
        ext_draw = ImageDraw.Draw(extents_layer)
        ext_draw.rounded_rectangle([xl, y0, xr, y1], radius=32, outline=(186, 230, 253, 70), width=3)

    # Forge-bolt polygon points (bold, crisp, iconic lightning/shift vector)
    bolt = [
        (566, 170),  # top peak
        (320, 534),  # mid-left elbow
        (492, 534),  # mid-inner left
        (424, 854),  # bottom tip
        (716, 466),  # mid-right elbow
        (534, 466),  # mid-inner right
    ]

    # Cutout gap around the bolt so the extent bars never bleed into the bolt edge
    cutout_mask = Image.new("L", (SIZE, SIZE), 255)
    cm_draw = ImageDraw.Draw(cutout_mask)
    cm_draw.polygon(bolt, fill=0)
    # Expand the cutout stroke for clean separation
    cm_draw.line(bolt + [bolt[0]], fill=0, width=44, joint="curve")
    extents_layer.putalpha(ImageChops.multiply(extents_layer.getchannel("A"), cutout_mask))
    canvas = Image.alpha_composite(canvas, extents_layer)

    # Soft shadow behind bolt
    bolt_shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(bolt_shadow).polygon([(x, y + 12) for (x, y) in bolt], fill=(0, 0, 0, 150))
    bolt_shadow = bolt_shadow.filter(ImageFilter.GaussianBlur(18))
    canvas = Image.alpha_composite(canvas, bolt_shadow)

    # Emerald-to-mint vertical gradient inside bolt
    bolt_grad = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    bgd = ImageDraw.Draw(bolt_grad)
    bolt_top = (110, 231, 183, 255)   # emerald-300
    bolt_mid = (52, 211, 153, 255)    # emerald-400
    bolt_bot = (5, 150, 105, 255)     # emerald-600
    for y in range(160, 865):
        t = (y - 160) / (865 - 160)
        if t < 0.45:
            col = lerp_color(bolt_top, bolt_mid, t / 0.45)
        else:
            col = lerp_color(bolt_mid, bolt_bot, (t - 0.45) / 0.55)
        bgd.line([(280, y), (740, y)], fill=col)

    bolt_mask = Image.new("L", (SIZE, SIZE), 0)
    ImageDraw.Draw(bolt_mask).polygon(bolt, fill=255)
    bolt_grad.putalpha(ImageChops.multiply(bolt_grad.getchannel("A"), bolt_mask))
    canvas = Image.alpha_composite(canvas, bolt_grad)

    # Crisp edge highlight on bolt
    bolt_edge = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(bolt_edge).line(bolt + [bolt[0]], fill=(209, 250, 229, 175), width=6, joint="curve")
    bolt_edge.putalpha(ImageChops.multiply(bolt_edge.getchannel("A"), bolt_mask))
    canvas = Image.alpha_composite(canvas, bolt_edge)

    return canvas


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    master = render_icon()

    sizes = {
        "icon.png": 512,
        "128x128@2x.png": 256,
        "128x128.png": 128,
        "32x32.png": 32,
    }
    for fname, px in sizes.items():
        resized = master.resize((px, px), Image.Resampling.LANCZOS)
        resized.save(OUT_DIR / fname, format="PNG")

    ico_sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    master.save(OUT_DIR / "icon.ico", format="ICO", sizes=ico_sizes)
    print(f"Generated icons in {OUT_DIR}")


if __name__ == "__main__":
    main()
