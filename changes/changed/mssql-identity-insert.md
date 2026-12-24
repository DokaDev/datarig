- SQL Server: an exported SQL `INSERT` file of a table with an identity column can be run as it is. It turns
  `IDENTITY_INSERT` on for the table first and off at the end. A copy as `INSERT` says that the server needs this.
