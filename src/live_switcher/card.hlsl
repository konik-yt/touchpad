// Draws the window switcher: the blurred screen behind, shadows, and windows that blur as they move.

static const int STEPS = 16;

cbuffer Card : register(b0) {
    // Screen to card, from where the card was to where it is. Three rows each.
    float4 path[(STEPS + 1) * 3];
    // Left, top, right and bottom of the part of the screen that can change.
    float4 area;
    float2 screen;
    // The size of the card and its corner radius, in pixels.
    float2 size;
    float radius;
    float alpha;
    // How much of the card's own color shows instead of its picture.
    float plain;
    float samples;
    float lod;
    // How strong the thin light edge is.
    float edge;
    // The softness of a shadow.
    float soft;
    // How dark the card is, from 0 for black to 1 for unchanged.
    float light;
    float4 color;
};

Texture2D picture : register(t0);
SamplerState smooth : register(s0);

float4 corner(uint id : SV_VertexID) : SV_Position {
    float2 at = float2(id & 1 ? area.z : area.x, id & 2 ? area.w : area.y) / screen;
    return float4(at.x * 2 - 1, 1 - at.y * 2, 0, 1);
}

// Fine noise that the eye does not notice. It hides the steps of the blur.
float noise(float2 at) {
    return frac(52.9829189 * frac(dot(at, float2(0.06711056, 0.00583715))));
}

// The place on the card, from 0 to 1 each way, at a time from 0 to STEPS.
float2 place(float2 at, float time) {
    int i = min((int)time, STEPS - 1);
    float part = time - i;
    float3 from = float3(at, 1);
    float3 p;
    p.x = dot(from, lerp(path[i * 3], path[i * 3 + 3], part).xyz);
    p.y = dot(from, lerp(path[i * 3 + 1], path[i * 3 + 4], part).xyz);
    p.z = dot(from, lerp(path[i * 3 + 2], path[i * 3 + 5], part).xyz);
    return p.z > 0.001 ? p.xy / p.z : float2(-9, -9);
}

// How far outside the rounded card a place is, in pixels. Negative inside.
float outside(float2 uv, float r) {
    float2 q = abs(uv - 0.5) * size - size * 0.5 + r;
    return length(max(q, 0)) + min(max(q.x, q.y), 0) - r;
}

float4 card(float4 at : SV_Position) : SV_Target {
    int count = max((int)samples, 1);
    float start = count > 1 ? noise(at.xy) : 0.5;
    float4 sum = 0;
    // Colors are added up as light, like in a camera, so bright parts leave bright streaks.
    [loop] for (int i = 0; i < count; i++) {
        float2 uv = place(at.xy, (i + start) / count * STEPS);
        float out_by = outside(uv, radius);
        float cover = saturate(0.5 - out_by);
        if (cover > 0) {
            float4 c = picture.SampleLevel(smooth, uv, lod);
            c = lerp(c, color, plain);
            c.rgb = lerp(c.rgb, 1, edge * saturate(1.5 + out_by));
            sum += float4(c.rgb * light * c.a, c.a) * cover;
        }
    }
    return sum / count * alpha;
}

float4 shadow(float4 at : SV_Position) : SV_Target {
    float far = saturate((outside(place(at.xy, STEPS * 0.5), radius + soft * 0.5) + soft * 0.5) / (soft * 1.5));
    float left = 1 - far;
    return float4(0, 0, 0, left * left * (3 - 2 * left) * alpha);
}

// A smooth curve through a small copy of the screen, without visible squares.
float3 soft_sample(float2 uv, float level) {
    float2 full;
    float levels;
    picture.GetDimensions((uint)level, full.x, full.y, levels);
    float2 p = uv * full - 0.5;
    float2 f = frac(p);
    p = floor(p);
    float2 w0 = (1 - f) * (1 - f) * (1 - f) / 6;
    float2 w1 = (4 - 6 * f * f + 3 * f * f * f) / 6;
    float2 w3 = f * f * f / 6;
    float2 w2 = 1 - w0 - w1 - w3;
    float2 g0 = w0 + w1, g1 = w2 + w3;
    float2 a = (p - 0.5 + w1 / g0 + 0.0) / full;
    float2 b = (p + 1.5 + w3 / g1 + 0.0) / full;
    return g0.y * (g0.x * picture.SampleLevel(smooth, float2(a.x, a.y), level).rgb
                 + g1.x * picture.SampleLevel(smooth, float2(b.x, a.y), level).rgb)
         + g1.y * (g0.x * picture.SampleLevel(smooth, float2(a.x, b.y), level).rgb
                 + g1.x * picture.SampleLevel(smooth, float2(b.x, b.y), level).rgb);
}

float4 backdrop(float4 at : SV_Position) : SV_Target {
    float2 uv = at.xy / screen;
    float3 c;
    if (lod <= 0.01) {
        c = picture.SampleLevel(smooth, uv, 0).rgb;
    } else {
        float low = floor(lod);
        c = lerp(soft_sample(uv, low), soft_sample(uv, low + 1), lod - low);
        // The first bit of blur comes in gradually.
        c = lerp(picture.SampleLevel(smooth, uv, 0).rgb, c, saturate(lod * 2));
    }
    // A little darker towards the edges, and noise so that dark gradients have no bands.
    float2 off = uv - 0.5;
    c *= light * (1 - plain * dot(off, off) * 0.8);
    return float4(c + (noise(at.xy) - 0.5) / 400, 1);
}
