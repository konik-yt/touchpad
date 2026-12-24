// Draws the deck. Every colour has its alpha multiplied in. Every shape is a
// quad of four corners, and the pixel shader finds the edge of the shape in it.

cbuffer Overlay : register(b0)
{
    float2 overlay;
    // 1 at 96 DPI.
    float scale;
    float dim;
};

Texture2D picture : register(t0);
Texture2D icon : register(t1);
SamplerState filtering : register(s0);

static const float3 BACKDROP = float3(0x06, 0x0B, 0x09) / 255.0;
static const float3 GREEN = float3(0x34, 0xE0, 0x80) / 255.0;
static const float3 GREY = float3(0x70, 0x78, 0x80) / 255.0;
static const float3 SURFACE_TOP = float3(0x3D, 0x42, 0x48) / 255.0;
static const float3 SURFACE_BOTTOM = float3(0x2F, 0x33, 0x38) / 255.0;

// The corners of a quad from -1 to 1, in the order of a triangle strip.
float2 corner(uint index)
{
    return float2(index & 1 ? 1 : -1, index & 2 ? 1 : -1);
}

// Takes overlay pixels times `w`. Keeping `w` makes the GPU interpolate in
// perspective.
float4 to_clip(float2 place, float w)
{
    return float4(place.x * 2 / overlay.x - w, w - place.y * 2 / overlay.y, 0, w);
}

// Less than one step of an 8-bit colour, to hide the bands in dark gradients.
float dither(float2 pixel)
{
    return (frac(52.9829189 * frac(dot(pixel, float2(0.06711056, 0.00583715)))) - 0.5) / 255;
}

// Puts one colour over another.
float4 over(float4 top, float4 below)
{
    return top + below * (1 - top.a);
}

// The darkened desktop.

float4 backdrop_vs(uint index : SV_VertexID) : SV_Position
{
    return float4(corner(index), 0, 1);
}

float4 backdrop_ps(float4 pixel : SV_Position) : SV_Target
{
    float2 from_middle = pixel.xy / overlay * 2 - 1;
    float alpha = dim * (0.69 + 0.055 * dot(from_middle, from_middle));
    alpha = saturate(alpha + dither(pixel.xy) * dim);
    return float4(BACKDROP, 1) * alpha;
}

// The dots of the floor.

struct Dot
{
    float4 pixel : SV_Position;
    // From the middle of the dot, in pixels.
    float2 at : AT;
    nointerpolation float radius : RADIUS;
    nointerpolation float lit : LIT;
    nointerpolation float opacity : OPACITY;
};

// How far the glow of a lit dot reaches, in radii.
static const float GLOW_REACH = 4;

Dot dot_vs(uint index : SV_VertexID, float4 place : ROW0, float4 look : ROW1)
{
    Dot ball;
    // A dot smaller than a pixel gets fainter instead, so it does not flicker
    // while it moves.
    ball.radius = max(place.z, 0.75);
    float missing = saturate(place.z / ball.radius);
    ball.opacity = look.x * missing * missing;
    ball.lit = saturate(place.w);
    float reach = ball.lit > 0.004 ? ball.radius * GLOW_REACH : ball.radius;
    ball.at = corner(index) * (reach + 1);
    ball.pixel = to_clip(place.xy + ball.at, 1);
    return ball;
}

float4 dot_ps(Dot ball) : SV_Target
{
    float distance = length(ball.at);
    float inside = saturate(ball.radius - distance + 0.5);

    // The light comes from the upper left.
    float2 across = ball.at / ball.radius;
    float3 normal = float3(across, sqrt(saturate(1 - dot(across, across))));
    float light = saturate(dot(normal, float3(-0.44, -0.56, 0.70)));
    float3 green = GREEN * (0.50 + 0.55 * light);
    green = lerp(green, float3(0.88, 1, 0.94), 0.65 * pow(light, 10));
    float4 color = float4(lerp(GREY, saturate(green), ball.lit), 1) * inside;

    float fade = saturate(1 - distance / (ball.radius * GLOW_REACH));
    float glow = 0.42 * ball.lit * fade * fade * fade;
    return over(color, float4(GREEN, 1) * glow) * ball.opacity;
}

// The cards. Lengths are in units of the card, before its matrix.

struct Card
{
    float4 pixel : SV_Position;
    // From the middle of the card.
    float2 at : AT;
    nointerpolation float2 half_size : HALF;
    nointerpolation float2 half_icon : ICON;
    nointerpolation float radius : RADIUS;
    // How many units one pixel at 96 DPI has.
    nointerpolation float unit : UNIT;
    nointerpolation float picture : PICTURE;
    // Opacity, shade, shadow and glow.
    nointerpolation float4 look : LOOK;
};

Card card_vs(
    uint index : SV_VertexID,
    float4 across : ROW0,
    float4 down : ROW1,
    float4 middle : ROW2,
    float4 size : ROW3,
    float4 look : ROW4,
    float4 rest : ROW5)
{
    Card card;
    card.half_size = size.xy;
    card.half_icon = rest.xy;
    card.radius = across.w;
    card.unit = down.w;
    card.picture = middle.w;
    card.look = look;
    card.at = corner(index) * size.zw;
    float3 place = card.at.x * across.xyz + card.at.y * down.xyz + middle.xyz;
    card.pixel = to_clip(place.xy, place.z);
    return card;
}

// How much of a pixel lies inside an edge. `pixel` is the size of a pixel in the
// units of `distance`, which is negative inside.
float coverage(float distance, float pixel)
{
    return saturate(0.5 - distance / pixel);
}

// Close to the error function, for the integral of a blur.
float2 erf(float2 x)
{
    float2 a = abs(x);
    float2 r = 1 + (0.278393 + (0.230389 + 0.078108 * a * a) * a) * a;
    r *= r;
    return sign(x) * (1 - 1 / (r * r));
}

// A blurred rectangle. The blur is much wider than the corners, so their
// roundness would not show.
float blurred(float2 at, float2 half_size, float sigma)
{
    float2 sides = erf((half_size - at) / (sigma * 1.41421)) + erf((half_size + at) / (sigma * 1.41421));
    return sides.x * sides.y * 0.25;
}

float4 card_ps(Card card) : SV_Target
{
    float opacity = card.look.x, shade = card.look.y;
    float shadow = card.look.z, glow = card.look.w;
    float2 at = card.at;
    float2 right = ddx(at), below = ddy(at);
    float grain = dither(card.pixel.xy);

    // The distance to the rounded edge, and the direction to it.
    float2 beyond = abs(at) - card.half_size + card.radius;
    float2 outward = beyond.x > 0 && beyond.y > 0 ? normalize(beyond)
        : beyond.x > beyond.y ? float2(1, 0) : float2(0, 1);
    float edge = min(max(beyond.x, beyond.y), 0) + length(max(beyond, 0)) - card.radius;
    outward *= at < 0 ? -1 : 1;
    // The size of a pixel in that direction. It differs per side on a turned card.
    float pixel = max(length(float2(dot(outward, right), dot(outward, below))), 1e-6);

    // The surface with the icon, and the picture over it.
    float height = at.y / card.half_size.y * 0.5 + 0.5;
    float4 face = float4(lerp(SURFACE_TOP, SURFACE_BOTTOM, saturate(height)) + grain, 1);
    float2 icon_edge = abs(at) - card.half_icon;
    float2 icon_pixel = max(float2(length(float2(right.x, below.x)), length(float2(right.y, below.y))), 1e-6);
    float2 icon_inside = saturate(0.5 - icon_edge / icon_pixel);
    float4 mark = icon.Sample(filtering, at / card.half_icon * 0.5 + 0.5);
    face = over(mark * icon_inside.x * icon_inside.y, face);
    float4 window = picture.Sample(filtering, at / card.half_size * 0.5 + 0.5);
    face = lerp(face, window, card.picture);

    // A thin light line inside the edge. The real window has none, so it goes
    // away together with the shadow and the glow.
    float inside = coverage(edge, pixel);
    float rim = inside - coverage(edge + card.unit, pixel);
    face.rgb = lerp(face.rgb, face.a, 0.12 * rim * saturate(max(shadow, glow)));
    face.rgb = lerp(face.rgb, BACKDROP * face.a, shade);

    // What lies behind the card. It does not show through the card, so the card
    // fades as one piece.
    float2 lower = at - float2(0, 14 * card.unit);
    float dark = 0.55 * shadow * blurred(lower, card.half_size, 20 * card.unit);
    float4 around = float4(0, 0, 0, saturate(dark + grain * shadow));
    float thickness = 2.5 * card.unit;
    float away = max(edge - thickness, 0) / card.unit;
    float fade = saturate(1 - away / 44);
    around = over(float4(GREEN, 1) * (0.42 * glow * fade * fade * exp(-away / 13)), around);
    around = over(float4(GREEN, 1) * (glow * coverage(edge - thickness, pixel)), around);

    return (face * inside + around * (1 - inside)) * opacity;
}

// The titles.

struct Title
{
    float4 pixel : SV_Position;
    float2 at : AT;
    nointerpolation float opacity : OPACITY;
};

Title title_vs(uint index : SV_VertexID, float4 place : ROW0, float4 look : ROW1)
{
    Title title;
    title.at = corner(index) * 0.5 + 0.5;
    title.opacity = look.x;
    title.pixel = to_clip(place.xy + corner(index) * place.zw, 1);
    return title;
}

float4 title_ps(Title title) : SV_Target
{
    return picture.Sample(filtering, title.at) * title.opacity;
}
