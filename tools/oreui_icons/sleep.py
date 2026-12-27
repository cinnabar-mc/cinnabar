"""Bedtime scenes fill the lower half of each 29x33 frame, leaving room for dream bubbles."""

from pixels import Canvas, from_map, rgb

W, H = 29, 33


def lantern(bright):
    """The flame flickers inside a stationary brass lantern."""
    canvas = Canvas(W, H)
    canvas.stamp(
        [
            "....egbbe....",
            "...eg...be...",
            "...eb...be...",
            "....eebee....",
            "...egggbbe...",
            "..egggbbbbe..",
            ".eeeeeeeeeee.",
            "..egaaaaabe..",
            "..egaayaabe..",
            "..egaayyabe.." if bright else "..egayyaabe..",
            "..egayywabe.." if bright else "..egaywyabe..",
            "..egaywwybe..",
            "..ebyyyyybe..",
            ".eeggggbbbee.",
            ".ebbbbbbbbbe.",
            "..eeeeeeeee..",
        ],
        {
            "e": rgb("#362942"),
            "g": rgb("#ffbf69"),
            "b": rgb("#ae5a40"),
            "a": rgb("#ff9b32" if bright else "#e67436"),
            "y": rgb("#ffe05a"),
            "w": rgb("#fffbd6"),
        },
        8,
        17,
    )
    return canvas


def moon(lift):
    """A rising crescent and a twinkling star."""
    canvas = Canvas(W, H)
    canvas.stamp(
        [
            ".....ggggg....",
            "...ggwwwg.....",
            "..gwwwyg......",
            ".gwwwyg.......",
            ".gwwyyg.......",
            "gwwyyyg.......",
            "gwyyyyg.......",
            "gyyyyyyg......",
            "gyyyyyyygg...g",
            ".gyyyyyyyyggyg",
            ".ggyyyyyyyyyg.",
            "..ggyyyyyyyg..",
            "...ggggyygg...",
            ".....gggg.....",
        ],
        {"g": rgb("#e28a42"), "y": rgb("#ffda61"), "w": rgb("#fffbd6")},
        6,
        18 - lift,
    )
    star = rgb("#d2eeff")
    canvas.stamp(["..s..", ".sss.", "sssss", ".sss.", "..s.."], {"s": star}, 16, 19)
    if lift:
        canvas.rect(23, 25, 3, 1, star)
        canvas.rect(24, 24, 1, 3, star)
    else:
        canvas.set(24, 25, star)
    return canvas


def dream(icon, lift):
    """The bubble and its icon float together above the scene."""
    canvas = Canvas(W, H)
    bubble = from_map(
        [
            "....ggg..ggg.......",
            "..ggwwwggwwwgg.ggg.",
            ".gwwwwwwwwwwwwgwwwg",
            "gwwwwwwwwwwwwwwwwwg",
            "gwwwwwwwwwwwwwwwwwg",
            ".gwwwwwwwwwwwwwwwwg",
            "gwwwwwwwwwwwwwwwwg.",
            "gwwwwwwwwwwwwwwwwwg",
            "gwwwwwwwwwwwwwwwwwg",
            ".gwwwwwwwwwwwwwwwg.",
            "..gggwwwgggwwwggg..",
            ".....ggg...ggg.....",
        ],
        {"g": rgb("#c4c8d0"), "w": rgb("#ffffff")},
    )
    top = 1 - lift
    canvas.paste(bubble, 1, top)
    canvas.paste(icon, 1 + (19 - icon.width) // 2, top + 2 + (8 - icon.height) // 2)
    dots = [(19, 13, 2), (21, 15, 1)] if lift else [(18, 13, 2), (21, 16, 1)]
    for x, y, size in dots:
        canvas.rect(x, y, size, size, rgb("#ffffff"))
    return canvas


DREAM_ICONS = {
    "apple": from_map(
        ["....g.", "...gg.", ".rr.rr", "rRrrrr", "rRrrrr", "rrrrrr", ".rrrr.", "..rr.."],
        {"g": rgb("#4ca83c"), "r": rgb("#e0443c"), "R": rgb("#f6a098")},
    ),
    "cloud": from_map(
        [
            "....bbb...",
            ".bbbwwsb..",
            "bwwwwwssb.",
            "bwsssssssb",
            ".bbbbbbbb.",
            "..........",
            "...r..r...",
            "..r..r....",
        ],
        {"b": rgb("#596aab"), "w": rgb("#c5e8ff"), "s": rgb("#91b8ef"), "r": rgb("#4485d7")},
    ),
    "gem": from_map(
        [".ccccc.", "cCcccdc", "ccccddc", ".ccddc.", "..cdc..", "...c..."],
        {"c": rgb("#5cd8e0"), "C": rgb("#d8fcff"), "d": rgb("#2ca0b4")},
    ),
    "cabin": from_map(
        ["...rr...", "..rrrr..", ".rrrrrr.", "rrrrrrrr", ".wwwwww.", ".wwddww.", ".wwddww."],
        {"r": rgb("#c4473c"), "w": rgb("#e0c890"), "d": rgb("#7a5028")},
    ),
    "pickaxe": from_map(
        ["..sssss..", ".s..b..s.", "s...b...s", "....b....", "....b....", "....b...."],
        {"s": rgb("#7c8ca0"), "b": rgb("#a8743e")},
    ),
    "flower": from_map(
        ["..r.r..", ".rrrrr.", "rrryrrr", ".rrrrr.", "..rgr..", "...g.g.", "...g..."],
        {"r": rgb("#e8484c"), "y": rgb("#f6d84c"), "g": rgb("#4ca83c")},
    ),
}

ANIMATIONS = {
    "lantern": (lantern(False), lantern(True)),
    "moon": (moon(0), moon(1)),
    **{name: (dream(icon, 0), dream(icon, 1)) for name, icon in DREAM_ICONS.items()},
}
