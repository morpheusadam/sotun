import click

@click.group()
def cli():
    pass

@cli.command("export")
@click.option("--format", "fmt", type=str, default="csv")
@click.option("--limit", type=int, required=True)
@click.argument("path")
def export(fmt, limit, path):
    pass
