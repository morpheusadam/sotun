<?php
Schema::create('orders', function (Blueprint $table) {
    $table->id();
    $table->foreignId('customer_id')->constrained();
    $table->decimal('total', 10, 2);
    $table->string('note')->nullable();
    $table->timestamps();
});
