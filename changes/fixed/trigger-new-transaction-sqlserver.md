- SQL Server: when such a trigger rolled back and began another transaction, datarig said that the changes were applied,
  though those before it were undone. Now the Apply fails and nothing is applied.
