"""What Rive's shader Makefile does for `minify d3d`, for computers without make."""
import glob, os, subprocess, sys, concurrent.futures as cf
args = sys.argv[1:]
src = args[args.index('-C') + 1]
out = next(a[4:] for a in args if a.startswith('OUT='))
flags = next(a[6:] for a in args if a.startswith('FLAGS=')).strip('"').split()
os.chdir(src)
os.makedirs(out + '/d3d', exist_ok=True)
names = sum((sorted(glob.glob('*.' + e)) for e in ('glsl', 'vert', 'frag', 'comp')), [])
subprocess.run([sys.executable, 'minify.py', *flags, '-o', out, *names], check=True)
jobs = [('root.sig.h', 'root.sig', ['/T', 'rootsig_1_1', '/E', 'ROOT_SIG']),
        ('tess_compute_root.sig.h', 'root.sig', ['/T', 'rootsig_1_1', '/E', 'TESS_COMPUTE_ROOT_SIG']),
        ('color_ramp.vert.h', 'color_ramp.hlsl', ['/D', 'VERTEX', '/T', 'vs_5_0']),
        ('color_ramp.frag.h', 'color_ramp.hlsl', ['/D', 'FRAGMENT', '/T', 'ps_5_0']),
        ('render_atlas.vert.h', 'render_atlas.hlsl', ['/D', 'VERTEX', '/T', 'vs_5_0']),
        ('render_atlas_stroke.frag.h', 'render_atlas.hlsl', ['/D', 'FRAGMENT', '/D', 'ATLAS_FEATHERED_STROKE', '/T', 'ps_5_0']),
        ('render_atlas_fill.frag.h', 'render_atlas.hlsl', ['/D', 'FRAGMENT', '/D', 'ATLAS_FEATHERED_FILL', '/T', 'ps_5_0']),
        ('tessellate.comp.h', 'tessellate.hlsl', ['/D', 'COMPUTE', '/T', 'cs_5_0'])]
def one(j):
    r = subprocess.run([os.environ['FXC'], '/nologo', '/I', out, *j[2], '/Fh', out + '/d3d/' + j[0], 'd3d/' + j[1]], capture_output=True, text=True)
    return j[0], r.returncode, r.stdout + r.stderr
with cf.ThreadPoolExecutor() as ex:
    bad = [r for r in ex.map(one, jobs) if r[1]]
for b in bad: print(*b)
sys.exit(bool(bad))
