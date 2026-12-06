import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'discover.dart';
import 'link.dart';
import 'scan_page.dart';
import 'settings.dart';
import 'settings_page.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
  runApp(
    MaterialApp(
      debugShowCheckedModeBanner: false,
      theme: ThemeData.dark(),
      home: const ConnectPage(),
    ),
  );
}

class ConnectPage extends StatefulWidget {
  const ConnectPage({super.key});
  @override
  State<ConnectPage> createState() => _ConnectPageState();
}

class _ConnectPageState extends State<ConnectPage> {
  final _ip = TextEditingController();
  final _pin = TextEditingController();
  Settings _s = Settings();
  String? _error;
  bool _loaded = false;
  final _found = <Found>[];
  bool _scanning = false;

  @override
  void initState() {
    super.initState();
    Settings.load().then(
      (s) => setState(() {
        _s = s;
        _loaded = true;
        if (s.hosts.isNotEmpty) _fill(s.hosts.first);
      }),
    );
    _scan();
  }

  void _fill(String host) {
    _ip.text = host;
    _pin.text = _s.pins[host] ?? '';
  }

  Future<void> _scan() async {
    setState(() {
      _found.clear();
      _scanning = true;
    });
    try {
      await scan((f) => mounted ? setState(() => _found.add(f)) : null);
    } catch (_) {} // no network / no permission: the list just stays empty
    if (mounted) setState(() => _scanning = false);
  }

  /// gameremote://pair?h=<ip:port>&c=<code> from the host window's QR: fill both fields and connect.
  Future<void> _scanQr() async {
    final raw = await Navigator.of(
      context,
    ).push<String>(MaterialPageRoute(builder: (_) => const ScanPage()));
    if (raw == null || !mounted) return;
    final q = Uri.tryParse(raw)?.queryParameters;
    final host = q?['h'], code = q?['c'];
    if (host == null || code == null) {
      return setState(() => _error = 'That QR code is not from Hayate');
    }
    _ip.text = host;
    _pin.text = code;
    await _connect();
  }

  Future<void> _connect([String? text]) async {
    if (text != null) _fill(text);
    final t = _ip.text.trim();
    final parts = t.split(':');
    final addr = InternetAddress.tryParse(parts[0]);
    final port = parts.length > 1 ? int.tryParse(parts[1]) : hostPort;
    if (addr == null || port == null || parts.length > 2) {
      return setState(
        () => _error =
            'Enter the host IPv4 address, e.g. 192.168.1.20 or 192.168.1.20:7777',
      );
    }
    setState(() => _error = null);
    _s.remember(t);
    _s.pins[t] = _pin.text.trim();
    await _s.save();
    if (!mounted) return;
    await Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) => ControllerPage(
          host: addr,
          port: port,
          settings: _s,
          pin: _pin.text.trim(),
        ),
      ),
    );
    if (mounted) setState(() {}); // recents order may have changed
  }

  @override
  Widget build(BuildContext context) {
    final field = TextField(
      controller: _ip,
      keyboardType: TextInputType.text, // a number pad has no ":" for ip:port
      decoration: InputDecoration(
        labelText: 'Host IP[:port]',
        helperText: 'default port $hostPort',
        errorText: _error,
        border: const OutlineInputBorder(),
        prefixIcon: const Icon(Icons.computer),
      ),
      onSubmitted: (_) => _connect(),
    );
    final connect = FilledButton.icon(
      onPressed: _connect,
      icon: const Icon(Icons.sports_esports),
      label: const Text('Connect'),
      style: FilledButton.styleFrom(minimumSize: const Size.fromHeight(52)),
    );
    final recents = ListView(
      children: [
        Row(
          children: [
            const Expanded(
              child: Text(
                'On this network',
                style: TextStyle(color: Colors.white54),
              ),
            ),
            if (_scanning)
              const SizedBox(
                width: 16,
                height: 16,
                child: CircularProgressIndicator(strokeWidth: 2),
              )
            else
              IconButton(
                icon: const Icon(Icons.refresh, size: 20),
                onPressed: _scan,
              ),
          ],
        ),
        if (!_scanning && _found.isEmpty)
          const Padding(
            padding: EdgeInsets.symmetric(vertical: 8),
            child: Text(
              'No host answered. Is the server running on this WiFi?',
              style: TextStyle(color: Colors.white30),
            ),
          ),
        for (final f in _found)
          Card(
            color: const Color(0xFF1E2A44),
            child: ListTile(
              leading: const Icon(
                Icons.wifi_tethering,
                color: Colors.lightBlueAccent,
              ),
              title: Text(f.name),
              subtitle: Text(f.hostPort),
              onTap: () => _connect(f.hostPort),
            ),
          ),
        const Padding(
          padding: EdgeInsets.only(top: 12, bottom: 8),
          child: Text('Recent hosts', style: TextStyle(color: Colors.white54)),
        ),
        if (_loaded && _s.hosts.isEmpty)
          const Text('None yet', style: TextStyle(color: Colors.white30)),
        for (final h in _s.hosts)
          Card(
            color: const Color(0xFF1E2330),
            child: ListTile(
              leading: const Icon(Icons.history, color: Colors.white54),
              title: Text(h),
              onTap: () => _connect(h),
              trailing: IconButton(
                icon: const Icon(Icons.close, size: 18),
                onPressed: () {
                  setState(() => _s.hosts.remove(h));
                  _s.save();
                },
              ),
            ),
          ),
      ],
    );
    return Scaffold(
      body: Container(
        decoration: const BoxDecoration(
          gradient: LinearGradient(
            begin: Alignment.topLeft,
            end: Alignment.bottomRight,
            colors: [Color(0xFF12151D), Color(0xFF1B2440)],
          ),
        ),
        child: SafeArea(
          child: Padding(
            padding: const EdgeInsets.all(24),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Row(
                        children: [
                          const Expanded(
                            child: Text(
                              'Hayate',
                              style: TextStyle(
                                fontSize: 30,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                          IconButton(
                            tooltip: 'Settings',
                            icon: const Icon(Icons.settings),
                            onPressed: () => Navigator.of(context).push(
                              MaterialPageRoute(
                                builder: (_) => SettingsPage(_s),
                              ),
                            ),
                          ),
                        ],
                      ),
                      const Text(
                        'Phone gamepad + low-latency stream',
                        style: TextStyle(color: Colors.white54),
                      ),
                      const SizedBox(height: 24),
                      field,
                      const SizedBox(height: 12),
                      TextField(
                        controller: _pin,
                        keyboardType: TextInputType
                            .visiblePassword, // letters + digits, no suggestions
                        textCapitalization: TextCapitalization.characters,
                        decoration: const InputDecoration(
                          labelText: 'Pairing code',
                          helperText:
                              'shown by the server at start (XXXX-XXXX-XXXX-XXXX); blank if auth is off',
                          border: OutlineInputBorder(),
                          prefixIcon: Icon(Icons.lock_outline),
                        ),
                        onSubmitted: (_) => _connect(),
                      ),
                      const SizedBox(height: 16),
                      Row(
                        children: [
                          Expanded(child: connect),
                          const SizedBox(width: 8),
                          OutlinedButton.icon(
                            onPressed: _scanQr,
                            icon: const Icon(Icons.qr_code_scanner),
                            label: const Text('Scan QR'),
                            style: OutlinedButton.styleFrom(
                              minimumSize: const Size(0, 52),
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 32),
                Expanded(child: recents),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

// ---------- layout ----------

class Btn {
  Btn(this.label, this.mask, this.c, this.r, [this.group = '']);
  final String label;
  final int mask;
  final Offset c;
  final double r;
  final String group;
}

/// A user-placeable piece of the pad: [dx], [dy] = move as a fraction of the screen width/height, [scale] = size,
/// [hidden] = not drawn and not touchable. Saved as JSON; InputLink.kt applies the same transform.
const kPadGroups = {
  'ls': 'Left stick',
  'rs': 'Right stick',
  'abxy': 'A B X Y',
  'dpad': 'D-pad',
  'lt': 'LT',
  'rt': 'RT',
  'lb': 'LB',
  'rb': 'RB',
  'back': 'Back',
  'start': 'Start',
  'guide': 'Guide',
  'l3': 'L3',
  'r3': 'R3',
};
const kPadDefault = [0.0, 0.0, 1.0, 0.0]; // dx, dy, scale, hidden (1 = hidden)

class Layout {
  /// [custom]: group -> [dx, dy, scale, hidden]. [editing]: hidden groups are kept so they can be put back.
  Layout(
    Size s, [
    double stickScale = 1,
    Map<String, List<double>> custom = const {},
    bool editing = false,
  ]) {
    final w = s.width, h = s.height;
    List<double> cu(String g) => custom[g] ?? kPadDefault;
    bool shown(String g) => cu(g)[3] == 0;
    void grow(String g, Rect r) =>
        bounds[g] = bounds[g]?.expandToInclude(r) ?? r;
    // one button of group g, default place p, group anchor a
    void add(String g, String n, int mask, Offset a, Offset p, double r) {
      final c = cu(g);
      final q = a + Offset(c[0] * w, c[1] * h) + (p - a) * c[2];
      grow(g, Rect.fromCircle(center: q, radius: r * c[2]));
      if (!shown(g)) hidden.add(g);
      if (shown(g) || editing) buttons.add(Btn(n, mask, q, r * c[2], g));
    }

    Offset moved(String g, Offset p) => p + Offset(cu(g)[0] * w, cu(g)[1] * h);
    final lc = cu('ls'), rc = cu('rs');
    leftC = moved('ls', Offset(0.36 * h, 0.68 * h));
    rightC = moved('rs', Offset(0.60 * w, 0.70 * h));
    stickRs = [0.16 * h * stickScale * lc[2], 0.16 * h * stickScale * rc[2]];
    leftOn =
        shown('ls') ||
        editing; // ring radius = thumb travel (Kotlin: same product)
    rightOn = shown('rs') || editing;
    grow('ls', Rect.fromCircle(center: leftC, radius: stickRs[0]));
    grow('rs', Rect.fromCircle(center: rightC, radius: stickRs[1]));
    if (!shown('ls')) hidden.add('ls');
    if (!shown('rs')) hidden.add('rs');

    final abxy = Offset(w - 0.28 * h, 0.62 * h), d = 0.16 * h, br = 0.085 * h;
    final dpad = Offset(0.38 * w, 0.70 * h), dd = 0.12 * h, dr = 0.065 * h;
    final top = 0.12 * h;
    add('abxy', 'Y', 0x8000, abxy, abxy + Offset(0, -d), br);
    add('abxy', 'A', 0x1000, abxy, abxy + Offset(0, d), br);
    add('abxy', 'X', 0x4000, abxy, abxy + Offset(-d, 0), br);
    add('abxy', 'B', 0x2000, abxy, abxy + Offset(d, 0), br);
    add('dpad', 'UP', 0x0001, dpad, dpad + Offset(0, -dd), dr);
    add('dpad', 'DOWN', 0x0002, dpad, dpad + Offset(0, dd), dr);
    add('dpad', 'LEFT', 0x0004, dpad, dpad + Offset(-dd, 0), dr);
    add('dpad', 'RIGHT', 0x0008, dpad, dpad + Offset(dd, 0), dr);
    void one(String g, String n, int mask, Offset p, double r) =>
        add(g, n, mask, p, p, r);
    one('lb', 'LB', 0x0100, Offset(0.36 * h, top), 0.09 * h);
    one('rb', 'RB', 0x0200, Offset(w - 0.36 * h, top), 0.09 * h);
    one('back', 'BACK', 0x0020, Offset(w / 2 - 0.14 * h, top), 0.06 * h);
    one('start', 'START', 0x0010, Offset(w / 2 + 0.14 * h, top), 0.06 * h);
    one('guide', 'GUIDE', 0x0400, Offset(w / 2, 0.30 * h), 0.05 * h);
    one('l3', 'L3', 0x0040, Offset(0.36 * h, 0.68 * h - 0.25 * h), 0.045 * h);
    one('r3', 'R3', 0x0080, Offset(0.60 * w, 0.70 * h - 0.25 * h), 0.045 * h);

    Rect trig(String g, Rect r) {
      final c = cu(g);
      final k = r.center + Offset(c[0] * w, c[1] * h);
      final q = Rect.fromCenter(
        center: k,
        width: r.width * c[2],
        height: r.height * c[2],
      );
      bounds[g] = q;
      if (!shown(g)) hidden.add(g);
      return shown(g) || editing ? q : Rect.zero;
    }

    trigL = trig('lt', Rect.fromLTRB(0.03 * h, 0, 0.21 * h, 0.36 * h));
    trigR = trig('rt', Rect.fromLTRB(w - 0.21 * h, 0, w - 0.03 * h, 0.36 * h));
  }

  final bounds =
      <String, Rect>{}; // every group's box, hidden or not (for the editor)
  final hidden = <String>{};
  late final List<Btn> buttons = [];
  late final Rect trigL,
      trigR; // analog triggers: how far down the finger is = how far pulled
  late final Offset leftC, rightC; // fixed stick centres
  late final List<double> stickRs; // ring radius per stick = thumb travel
  late final bool leftOn, rightOn;

  Btn? hit(Offset p) {
    for (final b in buttons) {
      if ((p - b.c).distance <= b.r * 1.15)
        return b; // a little slop around each button
    }
    return null;
  }

  /// 0 = left stick, 1 = right stick, null = not on a stick (touch may start up to 1.5 rings away)
  int? stickAt(Offset p) {
    if (leftOn && (p - leftC).distance <= stickRs[0] * 1.5) return 0;
    if (rightOn && (p - rightC).distance <= stickRs[1] * 1.5) return 1;
    return null;
  }

  /// 0..255; the bottom 15% of the trigger is full pull. Same formula as InputLink.kt.
  static int trigValue(Rect r, double y) =>
      (((y - r.top) / (r.height * 0.85)).clamp(0.0, 1.0) * 255).round();
}

class _Touch {
  _Touch({this.btn, this.stick, this.trig, required this.origin})
    : pos = origin;
  Btn? btn;
  final int? stick; // 0 = left, 1 = right (origin = the stick's fixed centre)
  final int? trig; // 0 = LT, 1 = RT
  final Offset origin;
  Offset pos;
}

// ---------- controller ----------

class ControllerPage extends StatefulWidget {
  const ControllerPage({
    super.key,
    required this.host,
    required this.port,
    required this.settings,
    required this.pin,
  });
  final String pin;
  final Settings settings;
  final InternetAddress host;
  final int port;
  @override
  State<ControllerPage> createState() => _ControllerPageState();
}

const _video = MethodChannel('gameremote/video');
// Input is sent from Kotlin (InputLink.kt, before Flutter sees the touch). --dart-define=FLUTTER_INPUT=true sends it
// from Dart instead (lib/link.dart), for A/B. Either way Flutter draws the pad.
const _kotlinInput = !bool.fromEnvironment('FLUTTER_INPUT');

class _ControllerPageState extends State<ControllerPage> {
  late final Link _link = _kotlinInput
      ? Link(widget.host, widget.port)
      : (Link(widget.host, widget.port)..start());
  final _touches = <int, _Touch>{};

  List<double> _grp(String g) => _cfg.padLayout[g] ?? [...kPadDefault];
  void _setGrp(String g, List<double> v) {
    final same = v[0] == 0 && v[1] == 0 && v[2] == 1 && v[3] == 0;
    if (same) {
      _cfg.padLayout.remove(g);
    } else {
      _cfg.padLayout[g] = v;
    }
  }

  void _setEdit(bool on) {
    setState(() {
      _edit = on;
      _sel = null;
      _menu = false;
    });
    if (!on) _cfg.save();
    _push(); // touches stay off while editing, and the new layout goes to Kotlin
  }

  // Editor: drag a control to move it; the bar at the bottom sizes, hides or resets it.
  Widget _editor(BoxConstraints box) {
    final l = _layout!;
    final g = _sel;
    final v = g == null ? null : _grp(g);
    return Stack(
      children: [
        Positioned.fill(
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onPanDown: (d) {
              String? best;
              double area = double.infinity;
              for (final e in l.bounds.entries) {
                final r = e.value.inflate(10);
                if (r.contains(d.localPosition) && r.width * r.height < area) {
                  best = e.key;
                  area = r.width * r.height;
                }
              }
              if (best != null) setState(() => _sel = best);
            },
            onPanUpdate: (d) {
              final g = _sel;
              if (g == null) return;
              final v = _grp(g);
              final c = l.bounds[g]!.center + d.delta;
              if (c.dx < 0 ||
                  c.dy < 0 ||
                  c.dx > box.maxWidth ||
                  c.dy > box.maxHeight)
                return;
              v[0] += d.delta.dx / box.maxWidth;
              v[1] += d.delta.dy / box.maxHeight;
              setState(() => _setGrp(g, v));
            },
          ),
        ),
        Positioned(
          left: 0,
          right: 0,
          bottom: 0,
          child: Container(
            color: const Color(0xEE1E2330),
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
            child: Row(
              children: [
                SizedBox(
                  width: 110,
                  child: Text(
                    g == null ? 'Tap a control' : kPadGroups[g]!,
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                ),
                if (v != null) ...[
                  const Text('Size'),
                  Expanded(
                    child: Slider(
                      value: v[2].clamp(0.5, 2.0),
                      min: 0.5,
                      max: 2.0,
                      onChanged: (x) =>
                          setState(() => _setGrp(g!, [v[0], v[1], x, v[3]])),
                    ),
                  ),
                  TextButton(
                    onPressed: () => setState(
                      () => _setGrp(g!, [v[0], v[1], v[2], v[3] == 0 ? 1 : 0]),
                    ),
                    child: Text(v[3] == 0 ? 'Hide' : 'Show'),
                  ),
                  TextButton(
                    onPressed: () => setState(() => _cfg.padLayout.remove(g)),
                    child: const Text('Reset it'),
                  ),
                ] else
                  const Spacer(),
                TextButton(
                  onPressed: () => setState(() => _cfg.padLayout.clear()),
                  child: const Text('Reset all'),
                ),
                FilledButton(
                  onPressed: () => _setEdit(false),
                  child: const Text('Done'),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  final _next = PadState();
  Layout? _layout;
  String _stats = 'connecting…';
  String _videoStats = '';
  late final Timer _statsTimer;
  bool _menu = false;
  bool _edit =
      false; // layout editor: touches move the controls instead of playing them
  String? _sel; // group being edited
  int _led = -1; // player slot of the host's virtual pad, -1 = unknown

  // Keyboard and mouse mode: the touch screen becomes a touchpad (Kotlin), this page adds the bar and the keyboard.
  bool _remote = false;
  int _remoteOn =
      -1; // the host's answer: -1 not known, 0 refused (host needs GR_REMOTE=1), 1 allowed
  bool _kb = false;
  int _mods =
      0; // one-shot modifiers for the next key: 1 shift, 2 ctrl, 4 alt, 8 win
  int _btns = 0; // click buttons held on the bar: 1 left, 2 right
  double _resv = -1; // bottom band Kotlin must leave to the bar
  static const _sentinel =
      '        '; // a few spaces to delete, so Backspace on an empty field still produces an event
  final _kbCtl = TextEditingController(text: _sentinel);
  final _kbFocus = FocusNode();
  String _kbPrev = _sentinel;

  void _setRemote(bool on) {
    setState(() {
      _remote = on;
      _menu = false;
      _kb = false;
      _mods = 0;
      _btns = 0;
      _remoteOn = -1;
      _resv = -1;
    });
    _video.invokeMethod('remote', {'on': on, 'top': 56.0});
    if (!on) _kbFocus.unfocus();
    _push();
  }

  void _toggleKb() {
    setState(() => _kb = !_kb);
    if (_kb) {
      _kbFocus.requestFocus();
    } else {
      _kbFocus.unfocus();
    }
  }

  void _rkey(int code, [int? mods]) {
    _video.invokeMethod('remote', {'key': code, 'mods': mods ?? _mods});
    if (_mods != 0) setState(() => _mods = 0);
  }

  void _rtext(String t) {
    if (t.isEmpty) return;
    final c = t.toLowerCase().codeUnitAt(0);
    final key = c >= 97 && c <= 122
        ? 40 + c - 97
        : (c >= 48 && c <= 57 ? 66 + c - 48 : 0);
    if (_mods != 0 && t.length == 1 && key != 0)
      return _rkey(key); // Ctrl+C and friends
    if (t == ' ') return _rkey(14, 0);
    _video.invokeMethod('remote', {'text': t});
    if (_mods != 0) setState(() => _mods = 0);
  }

  void _kbChanged(String t) {
    if (t.length < _kbPrev.length) {
      for (var i = 0; i < _kbPrev.length - t.length; i++) {
        _rkey(2, 0);
      }
    } else if (t.startsWith(_kbPrev)) {
      _rtext(t.substring(_kbPrev.length));
    }
    _kbPrev = t;
    if (t.length < 4 || t.length > 40) {
      _kbCtl.value = const TextEditingValue(
        text: _sentinel,
        selection: TextSelection.collapsed(offset: 8),
      );
      _kbPrev = _sentinel;
    }
  }

  void _btn(int bit, bool down) {
    _btns = down ? _btns | bit : _btns & ~bit;
    _video.invokeMethod('remote', {'buttons': _btns});
    setState(() {});
  }

  Widget _remoteBar(double inset) {
    Widget key(String label, VoidCallback tap, {bool on = false}) => Padding(
      padding: const EdgeInsets.symmetric(horizontal: 3),
      child: on
          ? FilledButton.tonal(
              onPressed: tap,
              style: FilledButton.styleFrom(
                minimumSize: const Size(48, 40),
                padding: const EdgeInsets.symmetric(horizontal: 10),
              ),
              child: Text(label),
            )
          : OutlinedButton(
              onPressed: tap,
              style: OutlinedButton.styleFrom(
                minimumSize: const Size(48, 40),
                padding: const EdgeInsets.symmetric(horizontal: 10),
              ),
              child: Text(label),
            ),
    );
    Widget hold(String label, int bit) => Padding(
      padding: const EdgeInsets.symmetric(horizontal: 3),
      child: Listener(
        onPointerDown: (_) => _btn(bit, true),
        onPointerUp: (_) => _btn(bit, false),
        onPointerCancel: (_) => _btn(bit, false),
        child: Container(
          constraints: const BoxConstraints(minWidth: 64, minHeight: 40),
          alignment: Alignment.center,
          decoration: BoxDecoration(
            color: _btns & bit != 0 ? const Color(0xFF6750A4) : Colors.white10,
            borderRadius: BorderRadius.circular(20),
          ),
          child: Text(label),
        ),
      ),
    );
    return Positioned(
      left: 0,
      right: 0,
      bottom: inset,
      height: 56,
      child: Container(
        color: const Color(0xE6101420),
        padding: const EdgeInsets.symmetric(horizontal: 6),
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Row(
            children: [
              IconButton(
                tooltip: 'Back to gamepad',
                icon: const Icon(Icons.sports_esports),
                onPressed: () => _setRemote(false),
              ),
              IconButton(
                tooltip: 'Keyboard',
                icon: Icon(
                  Icons.keyboard,
                  color: _kb ? Colors.lightBlueAccent : null,
                ),
                onPressed: _toggleKb,
              ),
              hold('Left', 1),
              hold('Right', 2),
              const SizedBox(width: 8),
              key(
                'Shift',
                () => setState(() => _mods ^= 1),
                on: _mods & 1 != 0,
              ),
              key('Ctrl', () => setState(() => _mods ^= 2), on: _mods & 2 != 0),
              key('Alt', () => setState(() => _mods ^= 4), on: _mods & 4 != 0),
              key('Win', () => setState(() => _mods ^= 8), on: _mods & 8 != 0),
              const SizedBox(width: 8),
              key('Esc', () => _rkey(4)),
              key('Tab', () => _rkey(3)),
              key('Enter', () => _rkey(1)),
              key('⌫', () => _rkey(2)),
              key('Del', () => _rkey(9)),
              key('←', () => _rkey(5)),
              key('↑', () => _rkey(6)),
              key('↓', () => _rkey(8)),
              key('→', () => _rkey(7)),
              key('Home', () => _rkey(10)),
              key('End', () => _rkey(11)),
              key('PgUp', () => _rkey(12)),
              key('PgDn', () => _rkey(13)),
              for (var i = 1; i <= 12; i++) key('F$i', () => _rkey(19 + i)),
            ],
          ),
        ),
      ),
    );
  }

  Settings get _cfg => widget.settings;

  @override
  void initState() {
    super.initState();
    // Video is decoded natively (Kotlin) onto a surface behind this transparent page.
    _video
        .invokeMethod('start', {
          'host': widget.host.address,
          'port': widget.port,
          'kotlinInput': _kotlinInput,
          'pin': widget.pin,
        })
        .then((_) => _push());
    _statsTimer = Timer.periodic(const Duration(milliseconds: 500), (_) async {
      final v = await _video.invokeMethod<String>('stats') ?? '';
      final led = _kotlinInput
          ? (await _video.invokeMethod<int>('led') ?? -1)
          : -1;
      if (_remote) {
        final r =
            await _video.invokeMethod<int>('remote', {
              'query': _remoteOn != 1,
            }) ??
            -1;
        if (mounted && r != _remoteOn) setState(() => _remoteOn = r);
      }
      if (!mounted) return;
      setState(() {
        _led = led;
        _stats = _kotlinInput
            ? ''
            : _link
                  .takeStats(); // Kotlin's input line comes with the video stats
        _videoStats = v;
      });
    });
  }

  @override
  void dispose() {
    _statsTimer.cancel();
    _kbCtl.dispose();
    _kbFocus.dispose();
    _video.invokeMethod('stop');
    _link.close();
    super.dispose();
  }

  // Tell Kotlin (which reads the touches) the settings that change how they map; enabled=false while the menu is up.
  void _push() => _video.invokeMethod('settings', {
    'deadzone': _cfg.deadzone,
    'stickScale': _cfg.stickSize,
    'enabled': !_menu && !_edit,
    'gyroMode': _cfg.gyroMode,
    'gyroSens': _cfg.gyroSens,
    'maxKbps': _cfg.maxMbps * 1000,
    'minKbps': _cfg.minMbps * 1000,
    'adaptive': _cfg.adaptive,
    'audio': _cfg.audio,
    'video': _cfg.video,
    'width': _cfg.width,
    'ltr': _cfg.ltr,
    'nack': _cfg.nack,
    'giveUpMs': _cfg.giveUpMs,
    'lowLatency': _cfg.lowLatency,
    'audioExtraMs': _cfg.audioExtraMs,
    'keepAwake': _cfg.keepAwake,
    'rumble': _cfg.rumble,
    'rumbleStrength': _cfg.rumbleStrength,
    'padLayout': _cfg.padLayoutJson,
  });

  void _setMenu(bool open) {
    setState(() => _menu = open);
    if (open) {
      _touches.clear();
      _update(null);
    } else {
      _cfg.save();
    }
    _push();
  }

  void _down(PointerDownEvent e) {
    if (_menu || _edit) return;
    final l = _layout!, p = e.localPosition;
    final b = l.hit(p);
    final trig = b != null
        ? null
        : l.trigL.contains(p)
        ? 0
        : l.trigR.contains(p)
        ? 1
        : null;
    final stick = (b != null || trig != null) ? null : l.stickAt(p);
    if (b == null && trig == null && stick == null) return;
    _touches[e.pointer] = _Touch(
      btn: b,
      trig: trig,
      stick: stick,
      origin: stick == null ? p : (stick == 0 ? l.leftC : l.rightC),
    )..pos = p; // a stick's ring is fixed, but the finger starts where it landed
    _update(e);
    if (b != null && _cfg.haptics)
      _video.invokeMethod('haptic', {
        'ms': _cfg.hapticMs,
        'amp': _cfg.hapticAmp,
      });
  }

  void _move(PointerMoveEvent e) {
    if (_menu || _edit) return;
    final t = _touches[e.pointer];
    if (t == null) return;
    t.pos = e.localPosition;
    if (t.stick == null && t.trig == null)
      t.btn = _layout!.hit(t.pos); // slide between buttons
    _update(e);
  }

  void _up(PointerEvent e) {
    if (_touches.remove(e.pointer) != null) _update(e);
  }

  void _update(PointerEvent? e) {
    final s = _next
      ..buttons = 0
      ..lx = 0
      ..ly = 0
      ..rx = 0
      ..ry = 0
      ..lt = 0
      ..rt = 0;
    for (final t in _touches.values) {
      s.buttons |= t.btn?.mask ?? 0;
      if (t.trig != null) {
        final l = _layout!;
        if (t.trig == 0) {
          s.lt = math.max(s.lt, Layout.trigValue(l.trigL, t.pos.dy));
        } else {
          s.rt = math.max(s.rt, Layout.trigValue(l.trigR, t.pos.dy));
        }
      }
      if (t.stick != null) {
        var v = (t.pos - t.origin) / _layout!.stickRs[t.stick!];
        if (v.distance > 1) v = v / v.distance;
        final dz = _cfg.deadzone, d = v.distance;
        if (dz > 0 && d > 0)
          v =
              v *
              ((d <= dz ? 0 : (d - dz) / (1 - dz)) /
                  d); // same radial dead zone as InputLink.kt
        final x = (v.dx * 32767).round(), y = (-v.dy * 32767).round();
        if (t.stick == 0) {
          s.lx = x;
          s.ly = y;
        } else {
          s.rx = x;
          s.ry = y;
        }
      }
    }
    if (s.sameAs(_link.pad)) return;
    s.touchUs = e?.timeStamp.inMicroseconds ?? 0;
    _link.pad.copyFrom(s);
    _link
        .sendNow(); // send before repainting: the network is the hot path, pixels are not
    setState(() {});
  }

  Widget _menuPanel(BoxConstraints box) {
    Widget slider(
      String label,
      double v,
      double min,
      double max,
      void Function(double) set,
      String Function(double) show,
    ) => Row(
      children: [
        SizedBox(width: 92, child: Text(label)),
        Expanded(
          child: Slider(
            value: v,
            min: min,
            max: max,
            onChanged: (x) => setState(() => set(x)),
            onChangeEnd: (_) => _push(),
          ),
        ),
        SizedBox(width: 42, child: Text(show(v), textAlign: TextAlign.end)),
      ],
    );
    return Positioned.fill(
      child: GestureDetector(
        onTap: () => _setMenu(false), // tap outside closes
        child: Container(
          color: Colors.black54,
          alignment: Alignment.center,
          child: GestureDetector(
            onTap: () {},
            child: Container(
              width: 420,
              constraints: BoxConstraints(maxHeight: box.maxHeight - 16),
              padding: const EdgeInsets.all(16),
              decoration: BoxDecoration(
                color: const Color(0xFF1E2330),
                borderRadius: BorderRadius.circular(16),
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Row(
                    children: [
                      const Text(
                        'Settings',
                        style: TextStyle(
                          fontSize: 18,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const Spacer(),
                      Text(
                        '${widget.host.address}:${widget.port}',
                        style: const TextStyle(color: Colors.white54),
                      ),
                    ],
                  ),
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      Expanded(
                        child: OutlinedButton(
                          onPressed: () => _setMenu(false),
                          child: const Text('Resume'),
                        ),
                      ),
                      const SizedBox(width: 12),
                      Expanded(
                        child: FilledButton(
                          style: FilledButton.styleFrom(
                            backgroundColor: Colors.red.shade700,
                          ),
                          onPressed: () {
                            _cfg.save();
                            Navigator.of(context).pop();
                          },
                          child: const Text('Disconnect'),
                        ),
                      ),
                    ],
                  ),
                  Align(
                    alignment: Alignment.centerLeft,
                    child: TextButton.icon(
                      onPressed: () => _setEdit(true),
                      icon: const Icon(Icons.open_with),
                      label: const Text('Edit controls layout'),
                    ),
                  ),
                  Align(
                    alignment: Alignment.centerLeft,
                    child: TextButton.icon(
                      onPressed: () => _setRemote(true),
                      icon: const Icon(Icons.mouse),
                      label: const Text('Keyboard & mouse mode'),
                    ),
                  ),
                  Flexible(
                    child: SingleChildScrollView(
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          SwitchListTile(
                            dense: true,
                            title: const Text('Video'),
                            value: _cfg.video,
                            onChanged: (v) {
                              setState(() => _cfg.video = v);
                              _push();
                            },
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Sound'),
                            value: _cfg.audio,
                            onChanged: (v) {
                              setState(() => _cfg.audio = v);
                              _push();
                            },
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Auto quality'),
                            value: _cfg.adaptive,
                            onChanged: (v) {
                              setState(() => _cfg.adaptive = v);
                              _push();
                            },
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Show player light'),
                            value: _cfg.showLed,
                            onChanged: (v) => setState(() => _cfg.showLed = v),
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Show frame rate'),
                            value: _cfg.showFps,
                            onChanged: (v) => setState(() => _cfg.showFps = v),
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Show speed info'),
                            value: _cfg.showStats,
                            onChanged: (v) =>
                                setState(() => _cfg.showStats = v),
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Vibration'),
                            value: _cfg.haptics,
                            onChanged: (v) => setState(() => _cfg.haptics = v),
                          ),
                          slider(
                            'Pad opacity',
                            _cfg.opacity,
                            0.3,
                            1,
                            (x) => _cfg.opacity = x,
                            (x) => '${(x * 100).round()}%',
                          ),
                          slider(
                            'Stick size',
                            _cfg.stickSize,
                            0.6,
                            1.4,
                            (x) => _cfg.stickSize = x,
                            (x) => '${(x * 100).round()}%',
                          ),
                          slider(
                            'Dead zone',
                            _cfg.deadzone,
                            0,
                            0.4,
                            (x) => _cfg.deadzone = x,
                            (x) => '${(x * 100).round()}%',
                          ),
                          Row(
                            children: [
                              const SizedBox(
                                width: 92,
                                child: Text('Tilt to aim'),
                              ),
                              Expanded(
                                child: SegmentedButton<int>(
                                  showSelectedIcon: false,
                                  segments: const [
                                    ButtonSegment(value: 0, label: Text('Off')),
                                    ButtonSegment(
                                      value: 1,
                                      label: Text('Always'),
                                    ),
                                    ButtonSegment(
                                      value: 2,
                                      label: Text('Holding LT'),
                                    ),
                                  ],
                                  selected: {_cfg.gyroMode},
                                  onSelectionChanged: (v) {
                                    setState(() => _cfg.gyroMode = v.first);
                                    _push();
                                  },
                                ),
                              ),
                            ],
                          ),
                          if (_cfg.gyroMode != 0)
                            slider(
                              'Tilt sens',
                              _cfg.gyroSens,
                              0.3,
                              3,
                              (x) => _cfg.gyroSens = x,
                              (x) => '${x.toStringAsFixed(1)}x',
                            ),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    backgroundColor: Colors.transparent,
    resizeToAvoidBottomInset: false,
    body: LayoutBuilder(
      builder: (context, box) {
        _layout = Layout(box.biggest, _cfg.stickSize, _cfg.padLayout, _edit);
        final inset = MediaQuery.of(context).viewInsets.bottom;
        final resv = _remote ? 56 + inset : 0.0;
        if (resv != _resv) {
          _resv = resv;
          WidgetsBinding.instance.addPostFrameCallback(
            (_) => _video.invokeMethod('remote', {'bottom': resv}),
          );
        }
        return Stack(
          children: [
            if (!_remote)
              Listener(
                behavior: HitTestBehavior.opaque,
                onPointerDown: _down,
                onPointerMove: _move,
                onPointerUp: _up,
                onPointerCancel: _up,
                child: CustomPaint(
                  size: box.biggest,
                  painter: _PadPainter(
                    _layout!,
                    _touches.values.toList(),
                    _cfg.opacity,
                    _edit ? _sel : null,
                    _edit,
                  ),
                ),
              ),
            if (_edit) _editor(box),
            if (_remote) _remoteBar(inset),
            if (_remote)
              Positioned(
                left: 0,
                top: 0,
                width: 1,
                height: 1,
                child: Opacity(
                  opacity: 0.01,
                  child: TextField(
                    controller: _kbCtl,
                    focusNode: _kbFocus,
                    autocorrect: false,
                    enableSuggestions: false,
                    keyboardType: TextInputType.visiblePassword,
                    onChanged: _kbChanged,
                    onEditingComplete: () => _rkey(1, 0),
                  ),
                ),
              ),
            if (_remote && _remoteOn == 0)
              Positioned(
                top: 64,
                left: 24,
                right: 24,
                child: IgnorePointer(
                  child: Container(
                    padding: const EdgeInsets.all(12),
                    decoration: BoxDecoration(
                      color: const Color(0xE6B3261E),
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: const Text(
                      'This PC does not allow keyboard and mouse. Start the host with GR_REMOTE=1 (or tick "Allow keyboard and mouse" in the host window).',
                      textAlign: TextAlign.center,
                    ),
                  ),
                ),
              ),
            if (!_remote && _cfg.showLed && _led >= 0 && _led < 4)
              Positioned(
                top: 9,
                right: 12,
                child: IgnorePointer(
                  child: Row(
                    children: [
                      for (var i = 0; i < 4; i++)
                        Container(
                          width: 9,
                          height: 9,
                          margin: const EdgeInsets.only(left: 5),
                          decoration: BoxDecoration(
                            shape: BoxShape.circle,
                            color: i == _led
                                ? Colors.lightGreenAccent
                                : Colors.white24,
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            if (_cfg.showFps)
              Positioned(
                top: 6,
                left: 10,
                child: IgnorePointer(
                  child: Text(
                    '${RegExp(r'video (\d+) fps').firstMatch(_videoStats)?.group(1) ?? '-'} fps',
                    style: const TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: Colors.white70,
                      shadows: [Shadow(blurRadius: 3)],
                    ),
                  ),
                ),
              ),
            if (_cfg.showStats)
              Positioned(
                top: 0.24 * box.maxHeight,
                left: 0,
                right: 0,
                child: IgnorePointer(
                  child: Text(
                    _stats.isEmpty ? _videoStats : '$_stats\n$_videoStats',
                    textAlign: TextAlign.center,
                    style: const TextStyle(
                      fontSize: 11,
                      color: Colors.white54,
                      fontFeatures: [FontFeature.tabularFigures()],
                    ),
                  ),
                ),
              ),
            if (!_remote)
              Positioned(
                top: 4,
                left: box.maxWidth / 2 - 20,
                child: IconButton(
                  icon: const Icon(Icons.tune, color: Colors.white54, size: 22),
                  onPressed: () => _setMenu(true),
                ),
              ),
            if (_videoStats.startsWith('auth: ') || _stats.startsWith('auth: '))
              Positioned.fill(
                child: Container(
                  color: Colors.black87,
                  alignment: Alignment.center,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        (_videoStats.startsWith('auth: ')
                                        ? _videoStats
                                        : _stats)
                                    .split('\n')
                                    .first
                                    .substring(6) ==
                                'wrong code'
                            ? 'Wrong pairing code'
                            : 'This host needs a pairing code',
                        style: const TextStyle(
                          fontSize: 22,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 8),
                      const Text(
                        'Go back and enter the pairing code the server printed.',
                        style: TextStyle(color: Colors.white70),
                      ),
                      const SizedBox(height: 16),
                      FilledButton(
                        onPressed: () => Navigator.of(context).pop(),
                        child: const Text('Back'),
                      ),
                    ],
                  ),
                ),
              ),
            if (_menu) _menuPanel(box),
          ],
        );
      },
    ),
  );
}

class _PadPainter extends CustomPainter {
  _PadPainter(this.l, this.touches, this.opacity, this.sel, this.editing);
  final String? sel;
  final bool editing;
  final Layout l;
  final List<_Touch> touches;
  final double opacity;

  static const _face = {
    'A': Color(0xFF4CAF50),
    'B': Color(0xFFE53935),
    'X': Color(0xFF1E88E5),
    'Y': Color(0xFFFFB300),
  };

  @override
  void paint(Canvas c, Size s) {
    final pressed = {for (final t in touches) t.btn};
    var fade = 1.0; // hidden groups, shown dim in the editor
    Color a(Color x, double k) =>
        x.withValues(alpha: (k * opacity * fade).clamp(0, 1));
    // analog triggers: a pill that fills from the top as the finger pulls down
    for (final i in [0, 1]) {
      final r = i == 0 ? l.trigL : l.trigR;
      if (r == Rect.zero) continue;
      fade = l.hidden.contains(i == 0 ? 'lt' : 'rt') ? 0.3 : 1;
      var v = 0;
      for (final t in touches.where((t) => t.trig == i)) {
        v = math.max(v, Layout.trigValue(r, t.pos.dy));
      }
      final pill = RRect.fromRectAndRadius(r, Radius.circular(r.width / 2));
      c.drawRRect(pill, Paint()..color = a(Colors.white, 0.08));
      if (v > 0) {
        c.save();
        c.clipRRect(pill);
        c.drawRect(
          Rect.fromLTRB(
            r.left,
            r.top,
            r.right,
            r.top + r.height * 0.85 * v / 255,
          ),
          Paint()..color = a(Colors.white, 0.35),
        );
        c.restore();
      }
      c.drawRRect(
        pill,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = v > 0 ? 3 : 2
          ..color = a(Colors.white, v > 0 ? 1.0 : 0.6),
      );
      final tp = TextPainter(
        text: TextSpan(
          text: i == 0 ? 'LT' : 'RT',
          style: TextStyle(
            color: a(Colors.white, 0.85),
            fontSize: r.width * 0.3,
            fontWeight: FontWeight.w600,
          ),
        ),
        textDirection: TextDirection.ltr,
      )..layout();
      tp.paint(c, Offset(r.center.dx - tp.width / 2, r.top + r.width * 0.25));
    }

    // fixed sticks: a ring that stays put, the knob follows the thumb
    for (final i in [0, 1]) {
      if (!(i == 0 ? l.leftOn : l.rightOn)) continue;
      fade = l.hidden.contains(i == 0 ? 'ls' : 'rs') ? 0.3 : 1;
      final centre = i == 0 ? l.leftC : l.rightC, sr = l.stickRs[i];
      c.drawCircle(centre, sr, Paint()..color = a(Colors.white, 0.07));
      c.drawCircle(
        centre,
        sr,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2
          ..color = a(Colors.white, 0.4),
      );
      var v = Offset.zero;
      for (final t in touches.where((t) => t.stick == i)) {
        v = t.pos - t.origin;
        v = v.distance > sr ? v / v.distance * sr : v;
      }
      final thumb = centre + v, tr = sr * 0.4;
      c.drawCircle(
        thumb,
        tr,
        Paint()
          ..shader = RadialGradient(
            colors: [a(Colors.white, 0.75), a(Colors.white, 0.35)],
          ).createShader(Rect.fromCircle(center: thumb, radius: tr)),
      );
    }

    for (final b in l.buttons) {
      fade = l.hidden.contains(b.group) ? 0.3 : 1;
      final down = pressed.contains(b);
      final base = _face[b.label] ?? Colors.white;
      final r = down ? b.r * 0.94 : b.r; // slight shrink while held
      c.drawCircle(b.c, r, Paint()..color = a(base, down ? 0.55 : 0.16));
      c.drawCircle(
        b.c,
        r,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = down ? 3 : 2
          ..color = a(base, down ? 1.0 : 0.6),
      );
      final ink = a(Colors.white, down ? 1.0 : 0.8);
      final k = b.r * 0.45;
      final stroke = Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = b.r * 0.12
        ..strokeJoin = StrokeJoin.round
        ..color = ink;
      switch (b.label) {
        case 'UP' ||
            'DOWN' ||
            'LEFT' ||
            'RIGHT': // drawn arrow head, not a glyph
          final d = switch (b.label) {
            'UP' => const Offset(0, -1),
            'DOWN' => const Offset(0, 1),
            'LEFT' => const Offset(-1, 0),
            _ => const Offset(1, 0),
          };
          final n = Offset(-d.dy, d.dx);
          c.drawPath(
            Path()
              ..moveTo(b.c.dx + d.dx * k, b.c.dy + d.dy * k)
              ..lineTo(
                b.c.dx - d.dx * k * 0.6 + n.dx * k,
                b.c.dy - d.dy * k * 0.6 + n.dy * k,
              )
              ..lineTo(
                b.c.dx - d.dx * k * 0.6 - n.dx * k,
                b.c.dy - d.dy * k * 0.6 - n.dy * k,
              )
              ..close(),
            Paint()..color = ink,
          );
        case 'BACK': // two overlapping squares
          final q = k * 0.8;
          c.drawRect(
            Rect.fromCenter(
              center: b.c + Offset(-q * 0.25, q * 0.25),
              width: q * 1.5,
              height: q * 1.5,
            ),
            stroke,
          );
          c.drawRect(
            Rect.fromCenter(
              center: b.c + Offset(q * 0.25, -q * 0.25),
              width: q * 1.5,
              height: q * 1.5,
            ),
            stroke,
          );
        case 'GUIDE': // circle with a cross, like the Xbox button
          c.drawCircle(b.c, k * 0.9, stroke);
          c.drawLine(
            b.c + Offset(-k * 0.5, -k * 0.5),
            b.c + Offset(k * 0.5, k * 0.5),
            stroke,
          );
          c.drawLine(
            b.c + Offset(k * 0.5, -k * 0.5),
            b.c + Offset(-k * 0.5, k * 0.5),
            stroke,
          );
        case 'START': // three bars
          for (final dy in [-k * 0.55, 0.0, k * 0.55]) {
            c.drawLine(
              b.c + Offset(-k * 0.8, dy),
              b.c + Offset(k * 0.8, dy),
              stroke..strokeCap = StrokeCap.round,
            );
          }
        default:
          final tp = TextPainter(
            text: TextSpan(
              text: b.label,
              style: TextStyle(
                color: ink,
                fontSize: b.r * 0.7,
                fontWeight: FontWeight.w600,
              ),
            ),
            textDirection: TextDirection.ltr,
          )..layout();
          tp.paint(c, b.c - Offset(tp.width / 2, tp.height / 2));
      }
    }
    if (editing) {
      for (final e in l.bounds.entries) {
        c.drawRRect(
          RRect.fromRectAndRadius(
            e.value.inflate(6),
            const Radius.circular(10),
          ),
          Paint()
            ..style = PaintingStyle.stroke
            ..strokeWidth = e.key == sel ? 3 : 1
            ..color = e.key == sel ? Colors.amber : Colors.white38,
        );
      }
    }
  }

  @override
  bool shouldRepaint(_PadPainter old) => true;
}
