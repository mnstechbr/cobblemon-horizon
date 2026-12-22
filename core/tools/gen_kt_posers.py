"""Writes assets/cobblemon/bedrock/pokemon/posers/kotlin/<poser>.json: each Kotlin-built poser
(VaryingModelRepository.inbuilt, its XxxModel.kt) as a JSON poser the renderer already reads."""
import json, glob, os, re, sys
here = os.path.dirname(os.path.abspath(__file__))
K = os.path.join(here, '../../java-original/common/src/main/kotlin/com/cobblemon/mod/common/client/render/models/blockbench')
OUT = os.path.join(here, '../assets/cobblemon/bedrock/pokemon/posers/kotlin')
SETS = {
    'ALL_POSES': ['STAND', 'WALK', 'SLEEP', 'HOVER', 'FLY', 'FLOAT', 'SWIM', 'GLIDE', 'SHOULDER_LEFT', 'SHOULDER_RIGHT', 'PROFILE', 'PORTRAIT', 'OPEN', 'NONE'],
    'FLYING_POSES': ['FLY', 'HOVER'], 'SWIMMING_POSES': ['SWIM', 'FLOAT'], 'STANDING_POSES': ['STAND', 'WALK'],
    'SHOULDER_POSES': ['SHOULDER_LEFT', 'SHOULDER_RIGHT'], 'UI_POSES': ['PROFILE', 'PORTRAIT'],
    'MOVING_POSES': ['WALK', 'SWIM', 'FLY'], 'STATIONARY_POSES': ['STAND', 'FLOAT', 'HOVER'], 'NO_GRAV_POSES': ['FLY', 'HOVER', 'SWIM'],
}
AXES = {'X_AXIS': 0, 'Y_AXIS': 1, 'Z_AXIS': 2}


def strip_comments(s):
    out, i, q = [], 0, False
    while i < len(s):
        c = s[i]
        if q:
            out.append(c)
            if c == '\\': out.append(s[i + 1]); i += 1
            elif c == '"': q = False
        elif c == '"': q = True; out.append(c)
        elif s.startswith('//', i):
            while i < len(s) and s[i] != '\n': i += 1
            continue
        elif s.startswith('/*', i):
            i = s.index('*/', i) + 2; continue
        else: out.append(c)
        i += 1
    return ''.join(out)


def balanced(s, i):
    """s[i] is an opening bracket: returns the index after its match."""
    depth, q = 0, False
    while i < len(s):
        c = s[i]
        if q:
            if c == '"': q = False
        elif c == '"': q = True
        elif c in '([{': depth += 1
        elif c in ')]}':
            depth -= 1
            if depth == 0: return i + 1
        i += 1
    raise ValueError('unbalanced')


def split_top(s):
    parts, depth, q, cur = [], 0, False, ''
    for c in s:
        if q:
            if c == '"': q = False
        elif c == '"': q = True
        elif c in '([{': depth += 1
        elif c in ')]}': depth -= 1
        elif c == ',' and depth == 0:
            parts.append(cur.strip()); cur = ''; continue
        cur += c
    if cur.strip(): parts.append(cur.strip())
    return parts


def calls(s, name):
    """Each `name(...)` (or `name {...}` trailing lambda) in s: (start, args text, end)."""
    for m in re.finditer(r'(?<![\w.])' + re.escape(name) + r'\s*\(', s):
        e = balanced(s, m.end() - 1)
        yield m.start(), s[m.end():e - 1], e


def kwargs(args):
    pos, kw = [], {}
    for a in split_top(args):
        m = re.match(r'^(\w+)\s*=(?!=)\s*(.*)$', a, re.S)
        if m: kw[m.group(1)] = m.group(2).strip()
        else: pos.append(a)
    return pos, kw


class Model:
    def __init__(self, src):
        self.s = strip_comments(src)
        self.parts = {}
        for m in re.finditer(r'val\s+(\w+)\s*(?::\s*\w+\??)?\s*=\s*(?:root\.registerChildWithAllChildren|getPart|registerChildWithAllChildren)\("([^"]+)"\)', self.s):
            self.parts[m.group(1)] = m.group(2)
        self.nums = {m.group(1): m.group(2) for m in re.finditer(r'val\s+(\w+)\s*=\s*(-?[\d.]+)F?\b(?!\s*to)', self.s)}
        # object : BiWingedFrame { override val leftWing = getPart(..) ... } frames, by name
        self.frames = {}
        for m in re.finditer(r'val\s+(\w+)\s*=\s*object\s*:\s*[\w, ]+\{', self.s):
            body = self.s[m.end() - 1:balanced(self.s, m.end() - 1)]
            self.frames[m.group(1)] = {k: v for k, v in re.findall(r'val\s+(\w+)\s*=\s*getPart\("([^"]+)"\)', body)}

    def num(self, t, d=None):
        if t is None: return d
        t = t.strip()
        rad = '.toRadians()' in t or 'toRadians(' in t
        t = re.sub(r'\.toRadians\(\)|toRadians\(|\)', '', t).strip()
        t = self.nums.get(t, t)
        t = t.rstrip('Ff').rstrip('.')
        try: v = float(t)
        except ValueError: return d
        return round(v * 3.141592653589793 / 180, 6) if rad else v

    def bone(self, var, d):
        return self.parts.get(var, d)


def bedrock_of(m, t):
    x = re.search(r'bedrock(?:Stateful)?\(\s*"([^"]+)"\s*,\s*"([^"]+)"', t)
    return x and (x.group(1), x.group(2))


def poses_of(t):
    t = re.sub(r'\s+', '', t)
    # Treat setOf(...) as one operand so subsequent + UI_POSES / - STAND
    # is not swallowed into a bogus type such as STAND)+UI_POSE.
    out, sign = [], '+'
    for tok in re.findall(r'setOf\([^()]*\)|[+-]|[\w.]+', t):
        if tok in '+-': sign = tok; continue
        if tok.startswith('setOf('):
            items = [x.split('.')[-1] for x in split_top(tok[6:-1]) if x]
        else:
            n = tok.split('.')[-1]
            items = SETS.get(n, [n])
        if sign == '+': out += [x for x in items if x not in out]
        else: out = [x for x in out if x not in items]
    return out


def cond_of(c):
    """A Kotlin pose condition lambda body as MoLang (None when it can't be read)."""
    c = c.strip()
    c = re.sub(r'it\.getEntity\(\)\?\.isStandingOn\(setOf\(([^)]*)\)\)\s*==\s*true', lambda m: 'q.is_standing_on_blocks(2, %s)' % m.group(1).replace('"', "'"), c)
    c = re.sub(r'it\.getEntity\(\)\?\.isStandingOn\(setOf\(([^)]*)\)\)\s*!=\s*true', lambda m: '!q.is_standing_on_blocks(2, %s)' % m.group(1).replace('"', "'"), c)
    c = re.sub(r'it\.getEntity\(\)\?\.isDusk\(\)\s*==\s*true', 'q.is_dusk', c)
    c = re.sub(r'it\.getEntity\(\)\?\.isDusk\(\)\s*!=\s*true', '!q.is_dusk', c)
    c = re.sub(r'\(it\.getEntity\(\) as\? PokemonEntity\)\?\.isFalling\(\)\s*==\s*true', 'q.is_falling', c)
    c = re.sub(r'\(it\.getEntity\(\) as\? PokemonEntity\)\?\.isFalling\(\)\s*!=\s*true', '!q.is_falling', c)
    c = re.sub(r'\(it\.getEntity\(\) as\? PokemonEntity\)\?\.ownerUUID\s*!=\s*null', '!q.is_wild', c)
    c = re.sub(r'\(it\.getEntity\(\) as\? PokemonEntity\)\?\.ownerUUID\s*==\s*null', 'q.is_wild', c)
    c = re.sub(r'it\.containsAspect\(DataKeys\.HAS_BEEN_SHEARED\)\.get\(\)', "q.has_aspect('sheared')", c)
    c = c.replace('it.isBattling', 'q.is_in_battle').replace('it.isUnderWater', 'q.is_underwater') \
        .replace('it.isInWaterOrRain', 'q.is_in_water_or_rain').replace('it.isInWater', 'q.is_touching_water')
    return None if 'it.' in c or 'it)' in c else c


def anim_of(m, t, warn):
    t = t.strip().rstrip(',')
    if t.startswith('WaveAnimation('):
        _, kw = kwargs(t[t.index('(') + 1:-1])
        if (kw.get('basedOnLimbSwing') == 'true' and kw.get('moveHead', 'false') == 'false'
                and kw['rotationAxis'].endswith('Y_AXIS') and kw['waveFunction'].startswith('sineFunction(')):
            _, wave = kwargs(kw['waveFunction'][len('sineFunction('):-1])
            args = [m.num(wave['amplitude']), m.num(wave['period']), m.num(kw['oscillationsScalar']), m.num(kw['headLength'])]
            segments = {}
            for var, fields in re.findall(r'val\s+(\w+)\s*=\s*WaveSegment\(([^)]+)\)', m.s):
                pos, named = kwargs(fields)
                part, length = pos if pos else (named['modelPart'], named['length'])
                segments[var] = (m.parts[part], m.num(length))
            for segment in split_top(kw['segments'][len('arrayOf('):-1]):
                args.extend(segments[segment])
            return 'q.limb_wave_y(' + ', '.join(map(repr, args)) + ')'
    if t.startswith('rootPart.translation(') and 'state.animationSeconds' in t:
        _, kw = kwargs(t[t.index('(') + 1:balanced(t, t.index('(')) - 1])
        if kw['axis'].endswith('Y_AXIS') and kw['function'].startswith('sineFunction('):
            _, wave = kwargs(kw['function'][len('sineFunction('):-1])
            return "q.sine_translation_y('%s', %g, %g)" % (m.parts['rootPart'], m.num(wave['amplitude']), m.num(wave['period']))
    if t.startswith('bedrock'):
        g = bedrock_of(m, t)
        return g and f"q.bedrock('{g[0]}', '{g[1]}')"
    if t.startswith('singleBoneLook') or t.startswith('SingleBoneLookAnimation'):
        _, kw = kwargs(t[t.index('(') + 1:-1])
        pm = 0.0 if kw.get('disableX') == 'true' else m.num(kw.get('pitchMultiplier'), 1.0)
        ym = 0.0 if kw.get('disableY') == 'true' else m.num(kw.get('yawMultiplier'), 1.0)
        a = [pm, ym, m.num(kw.get('maxPitch'), 70.0), m.num(kw.get('minPitch'), -45.0), m.num(kw.get('maxYaw'), 45.0), m.num(kw.get('minYaw'), -45.0)]
        return "q.look('%s', %s)" % (m.bone('head', 'head'), ', '.join(f'{x:g}' for x in a))
    if t.startswith('BipedWalkAnimation') or t.startswith('QuadrupedWalkAnimation') or t.startswith('BimanualSwingAnimation'):
        pos, kw = kwargs(t[t.index('(') + 1:-1])
        p = m.num(kw.get('periodMultiplier', kw.get('swingPeriodMultiplier')), 0.6662)
        if t.startswith('Biped'):
            return "q.biped_walk(%g, %g, '%s', '%s')" % (p, m.num(kw.get('amplitudeMultiplier'), 1.4), m.bone('leftLeg', 'leg_left'), m.bone('rightLeg', 'leg_right'))
        if t.startswith('Quadruped'):
            return "q.quadruped_walk(%g, %g, '%s', '%s', '%s', '%s')" % (p, m.num(kw.get('amplitudeMultiplier'), 1.4),
                m.bone('foreLeftLeg', 'leg_front_left'), m.bone('foreRightLeg', 'leg_front_right'), m.bone('hindLeftLeg', 'leg_back_left'), m.bone('hindRightLeg', 'leg_back_right'))
        return "q.bimanual_swing(%g, %g, '%s', '%s')" % (p, m.num(kw.get('amplitudeMultiplier'), 1.0), m.bone('leftArm', 'arm_left'), m.bone('rightArm', 'arm_right'))
    w = re.match(r'(?:(\w+)\.)?wingFlap\(|WingFlapIdleAnimation\(', t)
    if w:
        _, kw = kwargs(t[t.index('(') + 1:-1])
        frame = m.frames.get(w.group(1)) if w.group(1) else None
        left = (frame or {}).get('leftWing') or m.bone('leftWing', 'wing_left')
        right = (frame or {}).get('rightWing') or m.bone('rightWing', 'wing_right')
        f = kw.get('flapFunction', '')
        _, fk = kwargs(f[f.index('(') + 1:-1]) if '(' in f else ([], {})
        axis = 'xyz'[AXES.get((kw.get('axis') or 'Y_AXIS').split('.')[-1], 1)]
        if f.startswith('triangleFunction('):
            # The second wing pair starts 10 ms ahead in all three dragonfly models.
            clock = kw['timeVariable'].split('->')[-1].strip(' }')
            offset = re.fullmatch(r'(?:(\d+(?:\.\d+)?F?)\s*\+\s*)?state\.animationSeconds', clock)
            if not offset:
                warn(clock)
                return None
            return "q.triangle_wing_flap(%g, %g, %g, '%s', '%s', '%s', %g)" % (
                m.num(fk.get('amplitude'), 1), m.num(fk.get('period'), 1), m.num(fk.get('verticalShift'), 0),
                axis, left, right, m.num(offset.group(1), 0) - m.num(fk.get('phaseShift'), 0))
        return "q.sine_wing_flap(%g, %g, %g, '%s', '%s', '%s')" % (m.num(fk.get('amplitude'), 0.9), m.num(fk.get('period'), 0.9), m.num(fk.get('verticalShift'), 0.0), axis, left, right)
    warn(t[:60])
    return None


def part_of(m, t):
    x = re.match(r'(\w+)\.createTransformation\(\)(.*)$', t.strip(), re.S)
    if not x: return None
    p = {'part': m.bone(x.group(1), x.group(1)), 'position': [0, 0, 0], 'rotation': [0, 0, 0]}
    for fn, args in re.findall(r'\.(\w+)\(([^()]*(?:\([^()]*\)[^()]*)*)\)', x.group(2)):
        a = split_top(args)
        if fn == 'withVisibility':
            value = (kwargs(args)[1].get('visibility') or a[0]).strip()
            if value in ('true', 'false'):
                p['isVisible'] = value == 'true'
            elif value == 'isNotSheared' and 'val isNotSheared' in m.s:
                p['isVisible'] = "!q.has_aspect('sheared')"
            else:
                raise ValueError(f"Unknown part visibility: {value}")
        elif fn in ('addPosition', 'addRotation', 'addRotationDegrees') and len(a) == 2:
            k = AXES.get(a[0].split('.')[-1], 1)
            v = m.num(a[1], 0.0)
            if fn == 'addRotation': v = round(v * 180 / 3.141592653589793, 4)  # radians, the JSON pose wants degrees
            p['position' if fn == 'addPosition' else 'rotation'][k] += v
    return p


def convert(src, warn):
    m = Model(src)
    out = {}
    for key in ('portraitScale', 'profileScale'):
        x = re.search(r'override var ' + key + r'\s*=\s*(-?[\d.]+)', m.s)
        if x: out[key] = float(x.group(1))
    for key in ('portraitTranslation', 'profileTranslation'):
        x = re.search(r'override var ' + key + r'\s*=\s*Vec3\(([^)]*)\)', m.s)
        if x: out[key] = [m.num(v, 0.0) for v in split_top(x.group(1))]
    quirks = {}
    for x in re.finditer(r'val\s+(\w+)\s*=\s*quirk\s*(\([^)]*\))?\s*\{', m.s):
        body = m.s[x.end() - 1:balanced(m.s, x.end() - 1)]
        g = bedrock_of(m, body)
        if not g: continue
        lo, hi = 8.0, 30.0
        if x.group(2):
            r = re.search(r'(-?[\d.]+)F?\s+to\s+(-?[\d.]+)F?', x.group(2))
            if r: lo, hi = float(r.group(1)), float(r.group(2))
        kind = 'bedrock_primary_quirk' if 'PrimaryAnimation(' in body else 'bedrock_quirk'
        quirks[x.group(1)] = f"q.{kind}('{g[0]}', '{g[1]}', {lo:g}, {hi:g})"
    anims = {}
    cry = re.search(r'cryAnimation\s*=\s*CryProvider\s*\{[^}]*?bedrock(?:Stateful)?\(\s*"([^"]+)"\s*,\s*"([^"]+)"', m.s)
    if cry: anims['cry'] = f"q.bedrock_stateful('{cry.group(1)}', '{cry.group(2)}')"
    faint = re.search(r'override fun getFaintAnimation\([^)]*\)[^\n]*?bedrock(?:Stateful)?\(\s*"([^"]+)"\s*,\s*"([^"]+)"', m.s)
    if faint: anims['faint'] = f"q.bedrock_primary('{faint.group(1)}', '{faint.group(2)}', q.curve('one'))"
    # Explicit animation assignments in registerPoses override provider defaults.
    for name, expression in re.findall(r'animations\s*\[\s*"(\w+)"\s*\]\s*=\s*"([^"\n]+)"\.asExpressionLike\(\)', m.s):
        anims[name] = expression
    if anims: out['animations'] = anims
    poses = {}
    for n, (_, args, _) in enumerate(calls(m.s, 'registerPose')):
        _, kw = kwargs(args)
        name = (kw.get('poseName') or f'pose{n}').strip('"')
        while name in poses: name += '_'
        p = {'poseTypes': poses_of(kw['poseTypes']) if 'poseTypes' in kw else poses_of(kw.get('poseType', 'NONE'))}
        if 'condition' in kw:
            c = cond_of(kw['condition'].strip()[1:-1])
            if c is None: warn('condition ' + kw['condition'][:60])
            else: p['condition'] = c
        if 'transformTicks' in kw: p['transformTicks'] = m.num(kw['transformTicks'], 10.0)
        if 'animations' in kw:
            a = kw['animations']
            p['animations'] = [x for x in (anim_of(m, t, warn) for t in split_top(a[a.index('(') + 1:-1])) if x]
        if 'quirks' in kw:
            q = kw['quirks']
            p['quirks'] = [quirks[t.strip()] for t in split_top(q[q.index('(') + 1:-1]) if t.strip() in quirks]
        if 'transformedParts' in kw:
            t = kw['transformedParts']
            p['transformedParts'] = [x for x in (part_of(m, t) for t in split_top(t[t.index('(') + 1:-1])) if x]
        poses[name] = p
    out['poses'] = poses
    return out


def main():
    repo = open(f'{K}/repository/VaryingModelRepository.kt', encoding='utf8').read()
    files = {os.path.basename(f)[:-3]: f for f in glob.glob(f'{K}/pokemon/**/*.kt', recursive=True)}
    # registerJsonPosers runs after registerInBuiltPosers: a JSON poser of the same name wins
    json_posers = {os.path.basename(f)[:-5] for f in glob.glob(os.path.normpath(os.path.join(OUT, '..')) + '/**/*.json', recursive=True) if os.path.normpath(os.path.dirname(f)) != os.path.normpath(OUT)}
    os.makedirs(OUT, exist_ok=True)
    for f in glob.glob(f'{OUT}/*.json'): os.remove(f)
    n, warns = 0, []
    for name, cls in re.findall(r'inbuilt\("([^"]+)",\s*::\s*(\w+)\)', repo):
        if cls not in files or name in json_posers: continue
        out = convert(open(files[cls], encoding='utf8').read(), lambda w: warns.append(f'{name}: {w}'))
        if not out['poses']: continue
        # keys in file order matter (first suitable pose wins); json.dump keeps dict order
        with open(f'{OUT}/{name}.json', 'w') as f: json.dump(out, f, indent=1)
        n += 1
    print(n, 'posers;', len(warns), 'skipped:', *sorted(set(warns)), sep='\n')


if __name__ == '__main__':
    main()
