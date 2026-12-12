import typer
app = typer.Typer()

@app.command()
def hello(name: str, times: int = 1):
    pass
