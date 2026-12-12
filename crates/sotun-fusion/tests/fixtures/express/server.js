const express = require('express');
const app = express();
const router = express.Router();
app.get('/health', (req, res) => res.send('ok'));
router.post('/users/:id/notes', createNote);
app.delete('/users/:id', removeUser);
const client = { get(u) {} };
client.get('/not-a-route');
