import 'dart:convert';

import 'package:shared_preferences/shared_preferences.dart';

/// User settings, persisted. Read once at start; the in-game menu edits and saves them.
class Settings {
  bool showStats = true;
  bool showLed =
      true; // the pad's player light (which of four it is), top right
  bool showFps = false; // just the frame rate, top left
  bool haptics = true;
  bool rumble = true;
  int rumbleStrength = 100; // percent of what the game asks for, 10..100
  int hapticAmp = 255; // 1..255
  int hapticMs = 40; // pulse length: 20 light, 40 medium, 70 strong
  double opacity = 0.8; // pad drawing, 0.3..1
  double deadzone = 0.08; // stick, fraction of travel
  double stickSize = 1.0; // thumb travel vs the drawn ring (0.6..1.4)
  int gyroMode = 0; // 0 off, 1 always, 2 only while LT held
  double gyroSens = 1.0; // 1 = full stick at 120 deg/s
  int maxMbps =
      12; // stream: ceiling for the adaptive bitrate (host clamps 0.5..50)
  int minMbps = 1; // floor
  bool adaptive = true; // off: always ask for maxMbps
  bool audio = true;
  bool ltr =
      true; // fast loss recovery with long-term reference frames (off: keyframes only)
  bool nack = true; // ask the host to resend lost packets
  int giveUpMs =
      50; // how long a damaged frame is waited for before asking for a keyframe
  bool lowLatency = true; // decoder low-latency mode (applies on connect)
  int audioExtraMs = 0; // extra audio cushion
  int width =
      1280; // stream width in pixels (the host keeps the screen's aspect ratio)
  bool video = true; // off: controller only, no picture
  bool keepAwake = true;
  Map<String, List<double>> padLayout =
      {}; // group -> [dx, dy, scale, hidden]; empty = default layout
  Map<String, String> pins = {}; // "ip:port" -> PIN
  List<String> hosts = []; // most recent first, "ip[:port]"

  static Future<Settings> load() async {
    final p = await SharedPreferences.getInstance();
    return Settings()
      ..showStats = p.getBool('showStats') ?? true
      ..showFps = p.getBool('showFps') ?? false
      ..showLed = p.getBool('showLed') ?? true
      ..haptics = p.getBool('haptics') ?? true
      ..rumble = p.getBool('rumble') ?? true
      ..rumbleStrength = p.getInt('rumbleStrength') ?? 100
      ..hapticMs = p.getInt('hapticMs') ?? 40
      ..hapticAmp = p.getInt('hapticAmp') ?? 255
      ..opacity = p.getDouble('opacity') ?? 0.8
      ..deadzone = p.getDouble('deadzone') ?? 0.08
      ..stickSize = p.getDouble('stickSize') ?? 1.0
      ..gyroMode = p.getInt('gyroMode') ?? 0
      ..gyroSens = p.getDouble('gyroSens') ?? 1.0
      ..maxMbps = p.getInt('maxMbps') ?? 12
      ..minMbps = p.getInt('minMbps') ?? 1
      ..adaptive = p.getBool('adaptive') ?? true
      ..audio = p.getBool('audio') ?? true
      ..ltr = p.getBool('ltr') ?? true
      ..nack = p.getBool('nack') ?? true
      ..giveUpMs = p.getInt('giveUpMs') ?? 50
      ..lowLatency = p.getBool('lowLatency') ?? true
      ..audioExtraMs = p.getInt('audioExtraMs') ?? 0
      ..width = p.getInt('width') ?? 1280
      ..video = p.getBool('video') ?? true
      ..keepAwake = p.getBool('keepAwake') ?? true
      ..padLayout = _decode(p.getString('padLayout'))
      ..pins = {
        for (final e in p.getStringList('pins') ?? <String>[])
          e.split('=').first: e.split('=').skip(1).join('='),
      }
      ..hosts =
          p.getStringList('hosts') ??
          [if (p.getString('host') != null) p.getString('host')!];
  }

  Future<void> save() async {
    final p = await SharedPreferences.getInstance();
    await p.setBool('showStats', showStats);
    await p.setBool('showFps', showFps);
    await p.setBool('showLed', showLed);
    await p.setBool('haptics', haptics);
    await p.setBool('rumble', rumble);
    await p.setInt('rumbleStrength', rumbleStrength);
    await p.setInt('hapticMs', hapticMs);
    await p.setInt('hapticAmp', hapticAmp);
    await p.setDouble('opacity', opacity);
    await p.setDouble('deadzone', deadzone);
    await p.setDouble('stickSize', stickSize);
    await p.setInt('gyroMode', gyroMode);
    await p.setDouble('gyroSens', gyroSens);
    await p.setInt('maxMbps', maxMbps);
    await p.setInt('minMbps', minMbps);
    await p.setBool('adaptive', adaptive);
    await p.setBool('audio', audio);
    await p.setBool('ltr', ltr);
    await p.setBool('nack', nack);
    await p.setInt('giveUpMs', giveUpMs);
    await p.setBool('lowLatency', lowLatency);
    await p.setInt('audioExtraMs', audioExtraMs);
    await p.setInt('width', width);
    await p.setBool('video', video);
    await p.setBool('keepAwake', keepAwake);
    await p.setString('padLayout', padLayoutJson);
    await p.setStringList('hosts', hosts);
    await p.setStringList('pins', [
      for (final e in pins.entries) '${e.key}=${e.value}',
    ]);
  }

  /// Back to defaults; hosts and pairing codes stay.
  void reset() {
    final d = Settings();
    showStats = d.showStats;
    showFps = d.showFps;
    showLed = d.showLed;
    haptics = d.haptics;
    rumble = d.rumble;
    rumbleStrength = d.rumbleStrength;
    hapticMs = d.hapticMs;
    hapticAmp = d.hapticAmp;
    opacity = d.opacity;
    deadzone = d.deadzone;
    stickSize = d.stickSize;
    gyroMode = d.gyroMode;
    gyroSens = d.gyroSens;
    maxMbps = d.maxMbps;
    minMbps = d.minMbps;
    adaptive = d.adaptive;
    audio = d.audio;
    ltr = d.ltr;
    nack = d.nack;
    giveUpMs = d.giveUpMs;
    lowLatency = d.lowLatency;
    audioExtraMs = d.audioExtraMs;
    width = d.width;
    video = d.video;
    keepAwake = d.keepAwake;
  }

  String get padLayoutJson => jsonEncode(padLayout);

  static Map<String, List<double>> _decode(String? j) {
    try {
      return {
        for (final e in (jsonDecode(j ?? '{}') as Map).entries)
          e.key as String: [
            for (final v in e.value as List) (v as num).toDouble(),
          ],
      };
    } catch (_) {
      return {};
    }
  }

  void remember(String host) {
    hosts
      ..remove(host)
      ..insert(0, host);
    if (hosts.length > 8) hosts.removeRange(8, hosts.length);
  }
}
