-- lua hypr/shell/pack_test.lua, from the project's folder.
local K = dofile((arg and arg[0] or ""):gsub("pack_test%.lua$", "") .. "pack.lua")
local G = 16
local function sound(all, touch)
    for i, a in ipairs(all) do
        local near = #all == 1
        for j, b in ipairs(all) do
            if i ~= j then
                assert(not K.hit(a, b, G), string.format("%s over %s", a.a, b.a))
                near = near or K.hit(a, b, G + 2)
            end
        end
        assert(near or not touch, a.a .. " stands alone")
    end
end
local function spread(all)
    local x0, y0, x1, y1 = 1e9, 1e9, -1e9, -1e9
    for _, r in ipairs(all) do x0, y0, x1, y1 = math.min(x0, r.x), math.min(y0, r.y), math.max(x1, r.x + r.w), math.max(y1, r.y + r.h) end
    return x1 - x0, y1 - y0
end
local function at(all, a) for _, r in ipairs(all) do if r.a == a then return r end end end

-- One opened after another from the last: an island, not a ribbon.
math.randomseed(7)
local sizes = { { 1000, 700 }, { 500, 700 }, { 700, 400 }, { 1000, 500 }, { 600, 600 } }
for round = 1, 60 do
    local all = {}
    local n = 2 + round % 12
    for i = 1, n do
        local s = round % 3 == 0 and sizes[1] or sizes[math.random(#sizes)]
        local r = { a = "w" .. i, w = s[1], h = s[2], x = 0, y = 0 }
        if i > 1 then
            local cx, cy = K.middle(all)
            r.x, r.y = K.child(r.w, r.h, all[round % 2 == 0 and 1 or #all], all, G)
            all = K.island({ r, table.unpack(all) }, G, 0.9, cx, cy)
        else
            all = { r }
        end
        sound(all, true)
    end
    local w, h = spread(all)
    local area = 0
    for _, r in ipairs(all) do area = area + r.w * r.h end
    if n >= 6 then
        assert(w / h < 2.4 and h / w < 2.4, string.format("a ribbon: %d windows %.0fx%.0f", n, w, h))
        assert(area / (w * h) > 0.42, string.format("loose: %d windows, %.2f", n, area / (w * h)))
    end
    -- One goes: they close up. Nothing goes: nothing moves much.
    local left = {}
    for i, r in ipairs(all) do if i ~= 2 then left[#left + 1] = r end end
    local again = K.island(K.from_middle(left), G, 0.9)
    sound(again, true)
    -- Held over it, those about make way, sizes as they were.
    local held = table.remove(again, #again)
    if #again > 0 then
        held.x, held.y = math.random(-900, 900), math.random(-900, 900)
        held.x, held.y = K.slot(held, again, G)
        local cx, cy = K.middle(again)
        local parted = K.island({ held, table.unpack(again) }, G, 0.9, cx, cy)
        sound(parted, true)
        for _, r in ipairs(again) do local p = at(parted, r.a) assert(p.w == r.w and p.h == r.h) end
        assert(parted[1].x == held.x and parted[1].y == held.y)
    end
end

-- Put between two in a row: they part, the one held stays where it is.
local a, b = { a = "a", x = 0, y = 0, w = 500, h = 600 }, { a = "b", x = 516, y = 0, w = 500, h = 600 }
local c = { a = "c", x = 480, y = 10, w = 300, h = 600 }
c.x, c.y = K.slot(c, { a, b }, G)
assert(c.x == 516 and c.y == 0, c.x .. "," .. c.y)
local all = K.island({ c, a, b }, G, 0.9)
assert(at(all, "a").x == 0 and at(all, "b").x == 832 and at(all, "b").y == 0, at(all, "b").x .. "," .. at(all, "b").y)

-- Growing pushes the next one along, bit by bit, and back.
for w = 500, 700, 20 do
    local out = K.island({ { a = "a", x = 0, y = 0, w = w, h = 600 }, b }, G, 1.3)
    assert(at(out, "b").x == w + 16 and at(out, "b").y == 0)
end

-- One gets narrower among five: the one at its side comes along, no more.
local five = {
    { a = "c", x = 656, y = 36, w = 700, h = 986 }, { a = "a", x = 1288, y = 1030, w = 948, h = 986 }, { a = "b", x = 332, y = 1030, w = 948, h = 986 },
    { a = "d", x = 1612, y = 36, w = 948, h = 986 }, { a = "e", x = -300, y = 36, w = 948, h = 986 },
}
local out = K.island(five, 8, 4)
assert(at(out, "d").x == 1364 and at(out, "d").y == 36 and at(out, "a").x == 1288 and at(out, "b").x == 332 and at(out, "e").x == -300)
five[1].w = 1200
out = K.island(five, 8, 4)
assert(at(out, "d").x == 1864 and at(out, "d").y == 36 and at(out, "a").y == 1030, at(out, "d").x .. "," .. at(out, "d").y)

-- Two as big as the screen, over one another and apart.
do
    local function two(y) return { { x = 0, y = 0, w = 3440, h = 1440 }, { x = 26, y = y, w = 3440, h = 1440 } } end
    assert(K.over(two(1412), 16) and K.over(two(1450), 16) and not K.over(two(1456), 16) and not K.over(two(1500), 16))
    assert(K.whole(two(1456), 16) and not K.whole(two(1500), 16))
    local all = K.island(two(1412), 16, 1)
    assert(not K.over(all, 16) and K.whole(all, 16) and all[1].x == 0 and all[1].y == 0)
end

-- By which edges: from the middle of each side, from by a corner, and from
-- beyond it.
local held = { x = 100, y = 100, w = 400, h = 300 }
for _, c in ipairs({
    { 300, 95, "t" }, { 300, 405, "b" }, { 95, 250, "l" }, { 505, 250, "r" },
    { 110, 95, "lt" }, { 95, 110, "lt" }, { 95, 95, "lt" }, { 490, 95, "rt" }, { 505, 95, "rt" },
    { 110, 405, "lb" }, { 95, 390, "lb" }, { 505, 405, "rb" }, { 505, 390, "rb" },
}) do
    local e = K.edges(held, c[1], c[2], 24)
    local got = (e.l and "l" or "") .. (e.r and "r" or "") .. (e.t and "t" or "") .. (e.b and "b" or "")
    assert(got == c[3], c[1] .. "," .. c[2] .. ": " .. got .. ", not " .. c[3])
end

-- Free: nobody moves; no room, the nearest there is.
local x, y = K.spare({ x = 2000, y = 5, w = 300, h = 300 }, { a, b }, G)
assert(x == 2000 and y == 5)
x, y = K.spare({ x = 900, y = 100, w = 300, h = 300 }, { a, b }, G)
assert(x == 1032 and y == 100, x .. "," .. y)
x, y = K.drawn({ x = 1050, y = 12, w = 300, h = 300 }, { a, b }, G, 40)
assert(x == 1032 and y == 0)

-- Sizes that go well: half the screen, level with the next, up to it.
local function stop(e, v, r, o, room) return (K.stop(r, e, v, o, G, room or 1920, 28)) end
assert(stop("r", 960, a, {}) == 952 and stop("r", 1100, a, {}) == 1100)
assert(stop("b", 585, { x = 1032, y = 0, w = 300, h = 300 }, { b }, 1000) == 600)
local gap = { a = "g", x = 900, y = 0, w = 400, h = 600 }
assert(stop("r", 870, { x = 0, y = 0, w = 860, h = 600 }, { gap }, 3000) == 884)
assert(K.wall(a, "r", 700, { b }, G) == 500 and K.wall(a, "b", 700, { b }, G) == 700)

-- The next one that way.
assert(K.beside(a, { a, b }, 1, 0) == b and K.beside(a, { a, b }, -1, 0) == nil and K.beside(a, { a, b }, 0, 1) == nil)

-- Each shape is itself: as wide for its height as is asked, and full.
local function shape(name, wide, n, w, h)
    K.shaped(name, wide)
    local all = {}
    for i = 1, n do
        local r = { a = "s" .. i, w = w, h = h, x = 0, y = 0 }
        if #all > 0 then
            local cx, cy = K.middle(all)
            r.x, r.y = K.child(w, h, all[1], all, G)
            all = K.island({ r, all[1], table.unpack(all, 2) }, G, 0.9, cx, cy, 2)
        else
            all = { r }
        end
        sound(all, true)
    end
    all = K.gather(all, G)
    sound(all, true)
    K.shaped()
    local x, y = spread(all)
    return x / y, n * w * h / (x * y), all
end
if arg and arg[1] == "shapes" then
    for _, s in ipairs({ "round", "oval", "square", "rect" }) do
        for _, n in ipairs({ 4, 6, 8, 12, 20 }) do
            local a, f = shape(s, 2.39, n, 1000, 840)
            print(string.format("%-7s %2d windows: %.2f wide for its height, %.0f%% full", s, n, a, f * 100))
        end
    end
end
for _, n in ipairs({ 8, 12, 20 }) do
    local sq, re, ro, ov = shape("square", 2.39, n, 1000, 840), shape("rect", 2.39, n, 1000, 840), shape("round", 2.39, n, 1000, 840), shape("oval", 2.39, n, 1000, 840)
    assert(sq < 1.7 and ro < 1.7 and re > 1.7 and ov > 1.7, string.format("%d: %.2f %.2f %.2f %.2f", n, sq, re, ro, ov))
end
-- Eight alike in a rectangle: two whole rows.
local _, full = shape("rect", 2.39, 8, 1000, 840)
assert(full > 0.95, full)

-- Quick enough to go with the hand.
local many = {}
for i = 1, 16 do many[i] = { a = "m" .. i, x = (i % 4) * 900, y = (i // 4) * 700, w = 600 + i * 17, h = 400 + i * 11 } end
local t = os.clock()
for _ = 1, 10 do sound(K.island(many, G, 0.9), true) end
print(string.format("pack: ok, 16 windows in %.1f ms", (os.clock() - t) * 100))
