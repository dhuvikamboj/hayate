import 'package:shared_preferences/shared_preferences.dart';

/// User settings, persisted. Read once at start; the in-game menu edits and saves them.
class Settings {
  bool showStats = true;
  bool haptics = true;
  double opacity = 0.8; // pad drawing, 0.3..1
  double deadzone = 0.08; // stick, fraction of travel
  double stickSize = 1.0; // thumb travel vs the drawn ring (0.6..1.4)
  List<String> hosts = []; // most recent first, "ip[:port]"

  static Future<Settings> load() async {
    final p = await SharedPreferences.getInstance();
    return Settings()
      ..showStats = p.getBool('showStats') ?? true
      ..haptics = p.getBool('haptics') ?? true
      ..opacity = p.getDouble('opacity') ?? 0.8
      ..deadzone = p.getDouble('deadzone') ?? 0.08
      ..stickSize = p.getDouble('stickSize') ?? 1.0
      ..hosts =
          p.getStringList('hosts') ??
          [if (p.getString('host') != null) p.getString('host')!];
  }

  Future<void> save() async {
    final p = await SharedPreferences.getInstance();
    await p.setBool('showStats', showStats);
    await p.setBool('haptics', haptics);
    await p.setDouble('opacity', opacity);
    await p.setDouble('deadzone', deadzone);
    await p.setDouble('stickSize', stickSize);
    await p.setStringList('hosts', hosts);
  }

  void remember(String host) {
    hosts
      ..remove(host)
      ..insert(0, host);
    if (hosts.length > 8) hosts.removeRange(8, hosts.length);
  }
}
