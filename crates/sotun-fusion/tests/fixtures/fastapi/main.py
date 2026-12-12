from typing import Optional
from fastapi import FastAPI, Depends
from pydantic import BaseModel
app = FastAPI()

class Item(BaseModel):
    name: str
    price: float = 0.0
    note: Optional[str] = None

@app.get("/items/{item_id}")
def read_item(item_id: int, q: Optional[str] = None):
    return {}

@app.post("/items")
def make_item(item: Item, user=Depends(get_current_user)):
    return item
