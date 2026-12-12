<?php
class Order extends Model {
    protected $fillable = ['total', 'paid_at', 'note'];
    protected $casts = ['total' => 'decimal:2', 'paid_at' => 'datetime'];
    public function customer() {
        return $this->belongsTo(Customer::class);
    }
}
