import argparse
p = argparse.ArgumentParser()
p.add_argument("source")
p.add_argument("--dry-run", action="store_true")
p.add_argument("--count", type=int, default=3, required=True)
sub = p.add_subparsers()
sub.add_parser("sync")
