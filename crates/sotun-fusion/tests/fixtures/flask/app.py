from flask import Flask
app = Flask(__name__)

@app.route("/hello/<name>")
def hello(name):
    return name

@app.route("/save", methods=["POST", "PUT"])
def save():
    return "ok"
