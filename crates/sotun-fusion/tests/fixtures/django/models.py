from django.db import models

class Customer(models.Model):
    name = models.CharField(max_length=80)
    email = models.EmailField(unique=True)
    notes = models.TextField(blank=True)
    balance = models.DecimalField(max_digits=10, decimal_places=2, default=0)

class Invoice(models.Model):
    customer = models.ForeignKey(Customer, on_delete=models.CASCADE)
    issued = models.DateField()
    tags = models.ManyToManyField("Tag")
