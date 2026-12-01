-- The test databases of the SQL Server driver: `shop` and `datarig`, and the login `datarig`
-- (password Datarig-pw-1, a throwaway for local testing), the owner of both databases' content
-- (db_owner) and of nothing on the server. Run as sa by .github/scripts/load-mssql-test-db.sh.
-- Every statement checks first, so a second load changes nothing.
IF DB_ID(N'shop') IS NULL CREATE DATABASE shop;
GO
IF DB_ID(N'datarig') IS NULL CREATE DATABASE datarig;
GO
IF SUSER_ID(N'datarig') IS NULL
    CREATE LOGIN datarig WITH PASSWORD = N'Datarig-pw-1', DEFAULT_DATABASE = shop, CHECK_POLICY = OFF;
GO
USE shop;
GO
IF USER_ID(N'datarig') IS NULL CREATE USER datarig FOR LOGIN datarig;
GO
ALTER ROLE db_owner ADD MEMBER datarig;
GO
USE datarig;
GO
IF USER_ID(N'datarig') IS NULL CREATE USER datarig FOR LOGIN datarig;
GO
ALTER ROLE db_owner ADD MEMBER datarig;
GO
