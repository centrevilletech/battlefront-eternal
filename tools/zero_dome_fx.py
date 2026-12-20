"""Effects attached to the selected sky models in a 2005 mission."""

from ucfb import chunks, named_subarchives
from zero_config import parse, section
from zero_hash import fnv1a


def selected_dome(archives, sky_index, sky, world_source, sky_source):
    """Use the world's own dome first, otherwise the requested space package.
    Keep the owning section ahead of the archive root for resource lookup."""
    from extract import dome_models

    def dome(data, spans):
        for span in spans:
            for tag, b, e in chunks(data, *span):
                if tag == b"sky_":
                    return section(parse(data, b, e), "DomeInfo")
        return []

    world, spans = archives[0]
    layers = dome(world, spans[:1])
    if dome_models(layers) or not sky:
        return layers, world_source, (world, spans)
    data, spans = archives[sky_index]
    selected = next(((b, e) for h, b, e in named_subarchives(data)
                     if h == fnv1a(sky) and (b, e) in spans), None)
    if selected is None:
        return [], world_source, (world, [])
    return dome(data, [selected]), f"{sky_source};{sky}", (data, [selected, *spans[:1]])


def placements(layers, source, models, rigs, skipped, missing):
    """Keep socket transforms in dome space. Never use another model's root."""
    from extract import dome_models
    from zero_fx2 import finite, resource

    result = []
    for index, layer in enumerate(row for row in layers if row[0] == "DomeModel"):
        if not any(k == "Effect" for k, _, _ in layer[2]):
            continue
        with resource(skipped, f"{source}/dome/{index}"):
            (model, follow), = dome_models([layer])
            model = model.lower()
            follow = [finite(n) for n in follow or [1., 0.]]
            node = models.get(model)
            rig = (node[3].get(model) or rigs.get(model)) if node else None
            joints = {n.lower(): m for n, m in zip(rig["names"], rig["model"])} if rig else {}
            for key, values, _ in layer[2]:
                if key != "Effect":
                    continue
                with resource(skipped, f"{source}/{model}/Effect"):
                    name, joint = values[0].lower(), values[1].lower()
                    pause = finite(values[2]) if len(values) > 2 else 0.
                    if not name or not joint or joint not in joints:
                        missing.add((model, name, joint))
                        continue
                    result.append({"effect": f"sky/{index}/{name}", "hardpoint": joint,
                                   "matrix": [finite(v) for v in joints[joint]], "repeat": pause,
                                   "sky": {"name": name, "model": model, "source": source,
                                           "layer": index, "follow": follow}})
    return result


def scope_sprites(group, follow, images, selected):
    """Dome sprites must not resolve to a same-named side or map texture."""
    for emitter in group:
        geometry = emitter.get("geometry")
        if not geometry:
            continue
        geometry["skyFollow"] = follow
        if name := geometry.get("texture"):
            key = f"sky/{name.lower()}"
            if name.lower() in images:
                selected[key] = images[name.lower()]
            geometry["texture"] = key
        scope_sprites(geometry.get("emitters", ()), follow, images, selected)
