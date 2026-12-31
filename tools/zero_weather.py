"""Map-authored precipitation and lightning; absent/disabled effects never invent weather.

Type("Streaks") is rain; Type("Quads") is snow: textured squares spinning at Rotation ± RotationRange / 2
turns a second. The Wind effect's velocity changes every
1 / VelocityChangeRate seconds by up to VelocityRange. Lightning is its own
effect: a map can have it without rain.
"""
from zero_config import value


LIGHTNING = ('Color', 'SunlightFadeFactor', 'SkyDomeDarkenFactor', 'BrightnessMin', 'FadeTime',
             'TimeBetweenFlashesMinMax', 'TimeBetweenSubFlashesMinMax', 'NumSubFlashesMinMax',
             'HorizonAngleMinMax', 'SoundCrack', 'SoundSubCrack')


def _lightning(effects):
    bolt = effects.get('Lightning')
    if not bolt or not value(bolt, 'Enable', [0])[0]:
        return {}
    return {'lightning': {k: value(bolt, k) for k in LIGHTNING if value(bolt, k) is not None}}


def parse_weather(configs, *, swbf2=False):
    effects = {values[0]: children for entries in configs
               for name, values, children in entries if name == 'Effect' and values}
    # Only the second game consumes map lightning. Keep older map records stable.
    lightning = _lightning(effects) if swbf2 else {}
    rain = effects.get('Precipitation')
    if not rain or not value(rain, 'Enable', [0])[0]:
        return lightning or None
    keys = ('Type', 'Range', 'Color', 'Velocity', 'VelocityRange', 'ParticleDensity', 'ParticleDensityRange',
            'ParticleSize', 'StreakLength', 'AlphaMinMax', 'Texture', 'Rotation', 'RotationRange',
            'CameraCrossVelocityScale', 'CameraAxialVelocityScale',
            'GroundEffect', 'GroundEffectSpread', 'GroundEffectsPerSec')
    wind = effects.get('Wind', [])
    blowing = bool(value(wind, 'Enable', [0])[0])
    weather = {'precipitation': {k: value(rain, k) for k in keys if value(rain, k) is not None},
               'wind': value(wind, 'Velocity', [0, 0]) if blowing else [0, 0]}
    if blowing:
        weather['gusts'] = {'range': value(wind, 'VelocityRange', [0])[0], 'rate': value(wind, 'VelocityChangeRate', [0])[0]}
    return {**weather, **lightning}


def weather_textures(weather):
    return set((weather or {}).get('precipitation', {}).get('Texture', [])[:1])
