<?php
use Illuminate\Support\Facades\Route;
Route::get('/orders', [OrderController::class, 'index']);
Route::post('/orders/{order}/pay', 'OrderController@pay');
Route::apiResource('photos', PhotoController::class);
