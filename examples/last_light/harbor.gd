extends RefCounted

# Draw at one third the viewport resolution. The scene changes only on a commit.
const INK = "132038"
const SHADE = "26334d"
const GOLD = "ffcd69"
const GLOW = "fff4bc"
var image := Image.create(384, 158, false, Image.FORMAT_RGB8)
var rng := RandomNumberGenerator.new()

func box(x: int, y: int, w: int, h: int, color: String):
    var rect := Rect2i(x,y,w,h).intersection(Rect2i(0,0,384,158))
    if rect.has_area():
        image.fill_rect(rect,Color(color))

func disc(x: int, y: int, radius: int, color: String):
    for dy in range(-radius,radius+1):
        var half := int(sqrt(radius*radius-dy*dy))
        box(x-half,y+dy,half*2+1,1,color)

func spike(x: int, y: int, half: int, height: int, color: String):
    for i in height:
        var w := int(float(i)*half/height)
        box(x-w,y+i,w*2+1,1,color)

func paint(loose: bool, locked: bool, opened: bool, oil: bool, lit: bool, safe: bool) -> Image:
    rng.seed = 7624
    # Dusk, scattered stars, long clouds and a low sun.
    for y in 88:
        var t := float(y)/88
        var sky := Color("333363").lerp(Color("c56980"),minf(1.0,t*1.6))
        if t>0.625:
            sky = Color("c56980").lerp(Color("ffc376"),(t-0.625)/0.375)
        box(0,y,384,1,sky.to_html(false))
    for i in 52:
        box(rng.randi_range(0,383),rng.randi_range(0,43),1,1,"ffc8ae")
    disc(108,70,19,"ffac68")
    disc(108,70,16,GLOW)
    for i in 20:
        var x := rng.randi_range(-20,372)
        var y := rng.randi_range(18,78)
        var w := rng.randi_range(8,40)
        var tint := "fc9a83" if y>54 else "986284"
        box(x,y,w,1,tint)
        box(x+4,y-2,w/2,2,tint)
    for pos in [Vector2i(157,38),Vector2i(165,34),Vector2i(171,41)]:
        box(pos.x-3,pos.y,2,1,SHADE)
        box(pos.x+1,pos.y,2,1,SHADE)
        box(pos.x-1,pos.y+1,2,1,SHADE)
    # Two headlands
    for x in 384:
        var h := int(9+6*sin(x*0.067)+3*cos(x*0.19)+rng.randf()*2)
        if x<77 or (x>144 and x<215) or x>297:
            box(x,88-h,1,h,"805677")
        if x<54 or x>331:
            box(x,94-h,1,h,"433f64")
    for i in 34:
        spike(rng.randi_range(0,48),rng.randi_range(64,80),4,19,"433f64")
    for y in range(88,158):
        box(0,y,384,1,Color("936589").lerp(Color("163450"),float(y-88)/52).to_html(false))
        var shine := rng.randi_range(2,18)
        box(108-shine+rng.randi_range(-4,4),y,shine*2,1,GOLD if y%3 else "de8276")
    for i in 300:
        box(rng.randi_range(0,383),rng.randi_range(89,149),rng.randi_range(2,14),1,["ed9380","a97187","404267","57618b"][i%4])
    # Ferry on the horizon
    var ship := 117 if safe else 151
    box(ship-14,91,29,2,INK)
    box(ship-12,93,23,2,INK)
    box(ship-7,86,17,5,SHADE)
    box(ship-4,83,10,3,INK)
    box(ship,77,2,6,INK)
    box(ship+2,77,4,2,"d24c48")
    for i in 4:
        box(ship-5+i*4,87,2,2,GLOW)
    # The island and keeper's quarters
    for i in 34:
        var x := 253+i*4
        disc(x,106-int(17*sin(i*0.09)),rng.randi_range(7,14),INK)
    box(328,72,38,18,"c07765")
    box(346,73,20,17,"734760")
    box(358,60,4,12,INK)
    for i in 12:
        box(330-i/2,61+i,34+i,1,SHADE)
    for x in [338,350,357]:
        box(x,76,5,7,INK)
        box(x+1,77,3,4,GOLD)
    if lit:
        for i in range(36,304):
            var half := int((304-i)*0.065)+2
            for y in range(32-half,33+half):
                image.set_pixel(i,y,image.get_pixel(i,y).lerp(Color(GLOW),0.55*i/304))
    # Lighthouse
    for y in range(43,94):
        var half := 10+int((y-43)*0.15)
        var band := y in range(55,67) or y in range(80,90)
        box(305-half,y,half*2,1,INK)
        box(306-half,y,half*2-2,1,"974051" if band else "bc8490")
        box(306-half,y,half+2,1,"e45646" if band else "ffdbac")
        box(306-half,y,3,1,"ff8f54" if band else "fff2bb")
    for y in [48,70]:
        box(301,y,5,7,SHADE)
        box(302,y+1,2,4,GOLD if lit else "68516c")
    box(300,83,9,11,INK)
    box(290,93,30,3,SHADE)
    box(292,25,26,18,INK)
    box(294,26,22,13,GOLD if lit else "536187")
    if lit:
        disc(305,32,6,GLOW)
    for x in [299,310]:
        box(x,26,1,13,INK)
    box(288,40,34,4,INK)
    box(288,35,34,1,INK)
    for x in range(288,323,4):
        box(x,35,1,5,INK)
    spike(305,13,18,13,INK)
    spike(302,15,11,9,"ae4851")
    box(304,7,2,9,INK)
    disc(305,7,2,GOLD)
    # Pier boards
    for i in 6:
        var y := 119+i*7
        box(0,y,384,7,INK)
        box(0,y,384,6,["824858","693e51","50344c"][i/2])
        box(0,y,384,1,"bd6a58" if i<3 else "885060")
        for x in range(26+(i%2)*52,384,103):
            box(x,y,2,6,INK)
            box(x-3,y+2,1,1,INK)
        for j in 24:
            box(rng.randi_range(0,383),y+rng.randi_range(1,5),rng.randi_range(2,19),1,"493049")
    for x in [6,124,248,366]:
        box(x,101,12,30,INK)
        box(x+2,101,4,28,"754452")
        box(x,100,12,3,"e4895e")
        for y in [105,108]:
            box(x-1,y,14,2,"bc7658")
    # Brass key
    if loose:
        for dy in [2,0]:
            var color := INK if dy else GOLD
            disc(57,132+dy,7,color)
            disc(57,132+dy,4,"633a4d")
            box(63,130+dy,24,4,color)
            box(78,134+dy,3,4,color)
            box(84,134+dy,3,4,color)
        box(55,126,5,1,GLOW)
        box(66,130,20,1,GLOW)
    # Sea chest
    box(161,141,70,4,INK)
    var top := 87 if opened else 101
    box(166,top,58,42 if opened else 19,INK)
    box(169,top+3,52,14 if opened else 12,"77404b" if opened else "bc5d3f")
    box(169,top+2,52,2,"ff9d58")
    box(165,117,60,25,INK)
    box(168,121,54,18,"a74936")
    box(168,121,54,2,"e97b45")
    for y in [126,132]:
        box(168,y,54,1,"70303a")
    for x in [171,214]:
        box(x,top,5,41 if opened else 40,"633648")
        box(x,top,4,40 if not opened else 54,"d68a43")
        box(x,top+1,2,5,GOLD)
        for y in [122,135]:
            box(x+1,y,2,2,INK)
    if locked:
        box(189,113,12,13,INK)
        box(190,114,10,10,GOLD)
        disc(195,118,2,INK)
        box(194,119,2,4,INK)
    if opened and oil:
        box(190,102,10,14,INK)
        box(191,103,8,11,"56dec0")
        box(193,98,4,6,GLOW)
        box(192,97,6,2,GOLD)
    return image
