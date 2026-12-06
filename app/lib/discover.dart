import 'dart:async';
import 'dart:convert';
import 'dart:io';

/// A host that answered the discovery broadcast (wire format: server/src/main.rs, "Discovery").
class Found {
  Found(this.name, this.address, this.port);
  final String name;
  final String address;
  final int port;
  String get hostPort => '$address:$port';
}

const discoveryPort = 7778;

/// Broadcasts DISCOVER (255.255.255.255 and each /24 directed broadcast: some routers drop one or the other) every
/// 600 ms for [duration] and calls [onFound] once per distinct host.
Future<void> scan(
  void Function(Found) onFound, {
  Duration duration = const Duration(seconds: 3),
}) async {
  final sock = await RawDatagramSocket.bind(InternetAddress.anyIPv4, 0);
  sock.broadcastEnabled = true;
  final seen = <String>{};
  sock.listen((e) {
    if (e != RawSocketEvent.read) return;
    final d = sock.receive();
    if (d == null || d.data.length < 4 || d.data[0] != 12) return;
    final port = d.data[2] | d.data[3] << 8;
    final text = utf8
        .decode(d.data.sublist(4), allowMalformed: true)
        .split('\n');
    final f = Found(
      text[0],
      text.length > 1 && text[1].isNotEmpty ? text[1] : d.address.address,
      port,
    );
    if (seen.add(f.hostPort)) onFound(f);
  });
  final targets = <InternetAddress>{InternetAddress('255.255.255.255')};
  for (final i in await NetworkInterface.list(type: InternetAddressType.IPv4)) {
    for (final a in i.addresses) {
      final p = a.address.split('.');
      if (!a.isLoopback && p.length == 4)
        targets.add(InternetAddress('${p[0]}.${p[1]}.${p[2]}.255'));
    }
  }
  final end = DateTime.now().add(duration);
  while (DateTime.now().isBefore(end)) {
    for (final t in targets) {
      sock.send([11, 1, 0, 0], t, discoveryPort);
    }
    await Future.delayed(const Duration(milliseconds: 600));
  }
  await Future.delayed(const Duration(milliseconds: 300)); // late replies
  sock.close();
}
