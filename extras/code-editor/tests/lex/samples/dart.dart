import 'dart:math';

/// A greeter.
class Greeter {
  final String name;
  const Greeter(this.name);

  @override
  String toString() => 'Greeter($name, ${name.length})';
}

void main() async {
  final g = Greeter("world");
  var raw = r'no $interp';
  var multi = '''
    lines
  ''';
  print(g);
}
